//! Filesystem helpers: project file search, grep hits, ignore rules and text-file detection.

use super::*;

/// File names under `root` that contain `query` (case-insensitive), capped at
/// `limit`. Skips ignored/hidden directories; bounded so it stays snappy.
pub(super) fn find_files(
    root: &Path,
    query: &str,
    limit: usize,
    extra_ignore: &[String],
) -> Vec<PathBuf> {
    let needle = query.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut scanned = 0usize;
    while let Some(dir) = stack.pop() {
        if out.len() >= limit || scanned > 50_000 {
            break;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            scanned += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if is_ignored(&name, extra_ignore) {
                    continue;
                }
                stack.push(entry.path());
            } else if kind.is_file()
                && !is_ignored(&name, extra_ignore)
                && name.to_lowercase().contains(&needle)
            {
                out.push(entry.path());
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    out.sort();
    out
}

pub(super) const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "target",
    "node_modules",
    "dist",
    "build",
    ".idea",
    ".vscode",
    "__pycache__",
    ".venv",
    "venv",
];

/// Whether a file/directory name is ignored: the built-in list, or the project's
/// extra `ignore` rules. Matching is case-insensitive; a rule starting with `*`
/// is a suffix match (e.g. `*.log`, `*~`), otherwise it is an exact name.
pub(super) fn is_ignored(name: &str, extra: &[String]) -> bool {
    let lower = name.to_lowercase();
    if IGNORED_DIRS.iter().any(|ignored| lower == *ignored) {
        return true;
    }
    extra.iter().any(|rule| {
        let rule = rule.trim().to_lowercase();
        if rule.is_empty() {
            false
        } else if let Some(suffix) = rule.strip_prefix('*') {
            lower.ends_with(suffix)
        } else {
            lower == rule
        }
    })
}

/// Locate the bundled sample project: next to the executable (packaged/dist) or
/// in the repo's `examples/` during development.
pub(super) fn sample_project_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("sample-project"));
            candidates.push(dir.join("examples").join("sample-project"));
        }
    }
    candidates
        .push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/sample-project"));
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// Whether a file should open in the centre code editor rather than the
/// read-only text preview. Everything readable that isn't source/build code
/// (Markdown, logs, config, data, diffs, LaTeX, …) previews in the right panel.
pub(super) fn is_code_path(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "pyi"
            | "pyw"
            | "pyx"
            | "go"
            | "rb"
            | "rake"
            | "gemspec"
            | "ru"
            | "java"
            | "kt"
            | "kts"
            | "cs"
            | "csx"
            | "php"
            | "phtml"
            | "swift"
            | "lua"
            | "pl"
            | "pm"
            | "pod"
            | "r"
            | "scala"
            | "sc"
            | "dart"
            | "ex"
            | "exs"
            | "erl"
            | "hrl"
            | "hs"
            | "lhs"
            | "clj"
            | "cljs"
            | "cljc"
            | "edn"
            | "fs"
            | "fsi"
            | "fsx"
            | "zig"
            | "asm"
            | "s"
            | "nasm"
            | "jl"
            | "sol"
            | "groovy"
            | "gradle"
            | "vue"
            | "svelte"
            | "astro"
            | "ipynb"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hxx"
            | "hh"
            | "m"
            | "mm"
            | "ino"
            | "html"
            | "htm"
            | "xhtml"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ksh"
            | "ps1"
            | "psm1"
            | "psd1"
            | "bat"
            | "cmd"
            | "graphql"
            | "gql"
            | "proto"
            | "sql"
            | "tf"
            | "tfvars"
            | "hcl"
            | "nix"
            | "mk"
            | "mak"
            | "cmake"
    )
}

/// Cheap filter so find-in-files does not try to read binaries.
pub(super) fn is_text_file(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    !matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "ico"
            | "pdf"
            | "zip"
            | "gz"
            | "7z"
            | "rar"
            | "tar"
            | "exe"
            | "dll"
            | "so"
            | "dylib"
            | "bin"
            | "obj"
            | "lib"
            | "pdb"
            | "wasm"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "mp3"
            | "mp4"
            | "mov"
            | "avi"
            | "wav"
            | "webp"
    )
}

/// Walk `root` and collect lines that contain `query`.
pub(super) fn collect_hits(
    root: &Path,
    query: &str,
    case_sensitive: bool,
    max: usize,
    extra_ignore: &[String],
) -> Vec<SearchHit> {
    let needle = if case_sensitive {
        query.to_string()
    } else {
        query.to_lowercase()
    };
    let mut hits = Vec::new();
    let mut scanned = 0usize;
    let mut stack = vec![root.to_path_buf()];

    'outer: while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_ignored(&name, extra_ignore) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() && is_text_file(&path) {
                if is_ignored(&entry.file_name().to_string_lossy(), extra_ignore) {
                    continue;
                }
                scanned += 1;
                if scanned > 5_000 {
                    break 'outer;
                }
                if entry.metadata().map(|meta| meta.len()).unwrap_or(0) > 2_000_000 {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for (index, line) in text.lines().enumerate() {
                    let matched = if case_sensitive {
                        line.contains(&needle)
                    } else {
                        line.to_lowercase().contains(&needle)
                    };
                    if matched {
                        hits.push(SearchHit {
                            path: path.clone(),
                            line: index + 1,
                            preview: line.trim().chars().take(160).collect(),
                        });
                        if hits.len() >= max {
                            break 'outer;
                        }
                    }
                }
            }
        }
    }
    hits
}
