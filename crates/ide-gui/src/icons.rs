//! Custom vector icons drawn with a tiny software rasterizer.
//!
//! Every glyph is authored on a 24x24 grid (as in an SVG viewBox), rasterized
//! on a canvas of at least 128px with analytic edge coverage, then box-
//! downsampled to the final size. Supersampling like this keeps thin strokes
//! and small details smooth instead of relying on the renderer's 1x
//! anti-aliasing.
//!
//! The result is uploaded once per (icon, size) as a white texture and drawn
//! tinted, so a single bitmap serves every colour the UI needs.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use egui::{Color32, Painter, Pos2, Rect, Vec2};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// The one glyph size every icon is drawn at, so nothing ever looks off-size.
pub const GLYPH: f32 = 18.0;

/// Every glyph is rasterized on a canvas of at least this many pixels before
/// being scaled down, so edges stay smooth even at small display sizes.
const MIN_CANVAS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Chat,
    Plus,
    ArrowUp,
    ArrowLeft,
    ArrowRight,
    Stop,
    Close,
    Refresh,
    Folder,
    FolderPlus,
    File,
    FileJson,
    FileYaml,
    FilePython,
    FileHtml,
    FileCss,
    FileJs,
    FileTs,
    FileRust,
    FileMarkdown,
    FileShell,
    FileConfig,
    FileCLike,
    FileSql,
    FileXml,
    FileLock,
    FileLog,
    FileText,
    FileCsv,
    FileGo,
    FileRuby,
    FileJava,
    FileKotlin,
    FileCSharp,
    FilePhp,
    FileSwift,
    FileLua,
    FilePerl,
    FileR,
    FileScala,
    FileDart,
    FileElixir,
    FileErlang,
    FileHaskell,
    FileClojure,
    FileFSharp,
    FileZig,
    FileAssembly,
    FileJulia,
    FileSolidity,
    FileGraphql,
    FileProto,
    FileTerraform,
    FileNix,
    FileGroovy,
    FileVue,
    FileSvelte,
    FileAstro,
    FileNotebook,
    FileDocker,
    FileMake,
    FileGit,
    FileEnv,
    FileDatabase,
    FileArchive,
    FilePdf,
    FileAudio,
    FileVideo,
    FileFont,
    FileDiff,
    FileTex,
    FileKey,
    FileBinary,
    Image,
    Check,
    List,
    Sliders,
    Play,
    Terminal,
    Branch,
    Dot,
    Home,
    Search,
    Globe,
    ChevronDown,
    ChevronRight,
    Gear,
    Grid,
    Panel,
    ChatPanel,
    Edit,
    Help,
    Alert,
    Minimize,
    Maximize,
    Restore,
}

impl Icon {
    /// Every icon, for the gallery and completeness checks.
    pub const ALL: [Icon; 96] = [
        Icon::Chat,
        Icon::Plus,
        Icon::ArrowUp,
        Icon::ArrowLeft,
        Icon::ArrowRight,
        Icon::Stop,
        Icon::Close,
        Icon::Refresh,
        Icon::Folder,
        Icon::FolderPlus,
        Icon::File,
        Icon::FileJson,
        Icon::FileYaml,
        Icon::FilePython,
        Icon::FileHtml,
        Icon::FileCss,
        Icon::FileJs,
        Icon::FileTs,
        Icon::FileRust,
        Icon::FileMarkdown,
        Icon::FileShell,
        Icon::FileConfig,
        Icon::FileCLike,
        Icon::FileSql,
        Icon::FileXml,
        Icon::FileLock,
        Icon::FileLog,
        Icon::FileText,
        Icon::FileCsv,
        Icon::FileGo,
        Icon::FileRuby,
        Icon::FileJava,
        Icon::FileKotlin,
        Icon::FileCSharp,
        Icon::FilePhp,
        Icon::FileSwift,
        Icon::FileLua,
        Icon::FilePerl,
        Icon::FileR,
        Icon::FileScala,
        Icon::FileDart,
        Icon::FileElixir,
        Icon::FileErlang,
        Icon::FileHaskell,
        Icon::FileClojure,
        Icon::FileFSharp,
        Icon::FileZig,
        Icon::FileAssembly,
        Icon::FileJulia,
        Icon::FileSolidity,
        Icon::FileGraphql,
        Icon::FileProto,
        Icon::FileTerraform,
        Icon::FileNix,
        Icon::FileGroovy,
        Icon::FileVue,
        Icon::FileSvelte,
        Icon::FileAstro,
        Icon::FileNotebook,
        Icon::FileDocker,
        Icon::FileMake,
        Icon::FileGit,
        Icon::FileEnv,
        Icon::FileDatabase,
        Icon::FileArchive,
        Icon::FilePdf,
        Icon::FileAudio,
        Icon::FileVideo,
        Icon::FileFont,
        Icon::FileDiff,
        Icon::FileTex,
        Icon::FileKey,
        Icon::FileBinary,
        Icon::Image,
        Icon::Check,
        Icon::List,
        Icon::Sliders,
        Icon::Play,
        Icon::Terminal,
        Icon::Branch,
        Icon::Dot,
        Icon::Home,
        Icon::Search,
        Icon::Globe,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::Gear,
        Icon::Grid,
        Icon::Panel,
        Icon::ChatPanel,
        Icon::Edit,
        Icon::Help,
        Icon::Alert,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Restore,
    ];

    /// A short human name, used by the icon gallery and texture keys.
    pub fn name(self) -> &'static str {
        match self {
            Icon::Chat => "chat",
            Icon::Plus => "plus",
            Icon::ArrowUp => "arrow-up",
            Icon::ArrowLeft => "arrow-left",
            Icon::ArrowRight => "arrow-right",
            Icon::Stop => "stop",
            Icon::Close => "close",
            Icon::Refresh => "refresh",
            Icon::Folder => "folder",
            Icon::FolderPlus => "folder-plus",
            Icon::File => "file",
            Icon::FileJson => "file-json",
            Icon::FileYaml => "file-yaml",
            Icon::FilePython => "file-python",
            Icon::FileHtml => "file-html",
            Icon::FileCss => "file-css",
            Icon::FileJs => "file-js",
            Icon::FileTs => "file-ts",
            Icon::FileRust => "file-rust",
            Icon::FileMarkdown => "file-markdown",
            Icon::FileShell => "file-shell",
            Icon::FileConfig => "file-config",
            Icon::FileCLike => "file-c",
            Icon::FileSql => "file-sql",
            Icon::FileXml => "file-xml",
            Icon::FileLock => "file-lock",
            Icon::FileLog => "file-log",
            Icon::FileText => "file-text",
            Icon::FileCsv => "file-csv",
            Icon::FileGo => "file-go",
            Icon::FileRuby => "file-ruby",
            Icon::FileJava => "file-java",
            Icon::FileKotlin => "file-kotlin",
            Icon::FileCSharp => "file-csharp",
            Icon::FilePhp => "file-php",
            Icon::FileSwift => "file-swift",
            Icon::FileLua => "file-lua",
            Icon::FilePerl => "file-perl",
            Icon::FileR => "file-r",
            Icon::FileScala => "file-scala",
            Icon::FileDart => "file-dart",
            Icon::FileElixir => "file-elixir",
            Icon::FileErlang => "file-erlang",
            Icon::FileHaskell => "file-haskell",
            Icon::FileClojure => "file-clojure",
            Icon::FileFSharp => "file-fsharp",
            Icon::FileZig => "file-zig",
            Icon::FileAssembly => "file-assembly",
            Icon::FileJulia => "file-julia",
            Icon::FileSolidity => "file-solidity",
            Icon::FileGraphql => "file-graphql",
            Icon::FileProto => "file-proto",
            Icon::FileTerraform => "file-terraform",
            Icon::FileNix => "file-nix",
            Icon::FileGroovy => "file-groovy",
            Icon::FileVue => "file-vue",
            Icon::FileSvelte => "file-svelte",
            Icon::FileAstro => "file-astro",
            Icon::FileNotebook => "file-notebook",
            Icon::FileDocker => "file-docker",
            Icon::FileMake => "file-make",
            Icon::FileGit => "file-git",
            Icon::FileEnv => "file-env",
            Icon::FileDatabase => "file-database",
            Icon::FileArchive => "file-archive",
            Icon::FilePdf => "file-pdf",
            Icon::FileAudio => "file-audio",
            Icon::FileVideo => "file-video",
            Icon::FileFont => "file-font",
            Icon::FileDiff => "file-diff",
            Icon::FileTex => "file-tex",
            Icon::FileKey => "file-key",
            Icon::FileBinary => "file-binary",
            Icon::Image => "image",
            Icon::Check => "check",
            Icon::List => "list",
            Icon::Sliders => "sliders",
            Icon::Play => "play",
            Icon::Terminal => "terminal",
            Icon::Branch => "branch",
            Icon::Dot => "dot",
            Icon::Home => "home",
            Icon::Search => "search",
            Icon::Globe => "globe",
            Icon::ChevronDown => "chevron-down",
            Icon::ChevronRight => "chevron-right",
            Icon::Gear => "gear",
            Icon::Grid => "grid",
            Icon::Panel => "panel",
            Icon::ChatPanel => "chat-panel",
            Icon::Edit => "edit",
            Icon::Help => "help",
            Icon::Alert => "alert",
            Icon::Minimize => "minimize",
            Icon::Maximize => "maximize",
            Icon::Restore => "restore",
        }
    }

    /// A friendly, plain-language name announced by screen readers for an
    /// icon-only control (accessibility). Distinct from [`Icon::name`], which is
    /// a kebab-case id used for texture keys.
    pub fn accessible_label(self) -> &'static str {
        match self {
            Icon::Chat => "Chat",
            Icon::Plus => "Add",
            Icon::ArrowUp => "Send",
            Icon::ArrowLeft => "Back",
            Icon::ArrowRight => "Forward",
            Icon::Stop => "Stop",
            Icon::Close => "Close",
            Icon::Refresh => "Refresh",
            Icon::Folder => "Folder",
            Icon::FolderPlus => "New project",
            Icon::File => "File",
            Icon::FileJson => "JSON file",
            Icon::FileYaml => "YAML file",
            Icon::FilePython => "Python file",
            Icon::FileHtml => "HTML file",
            Icon::FileCss => "CSS file",
            Icon::FileJs => "JavaScript file",
            Icon::FileTs => "TypeScript file",
            Icon::FileRust => "Rust file",
            Icon::FileMarkdown => "Markdown file",
            Icon::FileShell => "Shell script",
            Icon::FileConfig => "Config file",
            Icon::FileCLike => "C file",
            Icon::FileSql => "SQL file",
            Icon::FileXml => "XML file",
            Icon::FileLock => "Lock file",
            Icon::FileLog => "Log file",
            Icon::FileText => "Text file",
            Icon::FileCsv => "CSV file",
            Icon::FileGo => "Go file",
            Icon::FileRuby => "Ruby file",
            Icon::FileJava => "Java file",
            Icon::FileKotlin => "Kotlin file",
            Icon::FileCSharp => "C# file",
            Icon::FilePhp => "PHP file",
            Icon::FileSwift => "Swift file",
            Icon::FileLua => "Lua file",
            Icon::FilePerl => "Perl file",
            Icon::FileR => "R file",
            Icon::FileScala => "Scala file",
            Icon::FileDart => "Dart file",
            Icon::FileElixir => "Elixir file",
            Icon::FileErlang => "Erlang file",
            Icon::FileHaskell => "Haskell file",
            Icon::FileClojure => "Clojure file",
            Icon::FileFSharp => "F# file",
            Icon::FileZig => "Zig file",
            Icon::FileAssembly => "Assembly file",
            Icon::FileJulia => "Julia file",
            Icon::FileSolidity => "Solidity file",
            Icon::FileGraphql => "GraphQL file",
            Icon::FileProto => "Protobuf file",
            Icon::FileTerraform => "Terraform file",
            Icon::FileNix => "Nix file",
            Icon::FileGroovy => "Groovy file",
            Icon::FileVue => "Vue file",
            Icon::FileSvelte => "Svelte file",
            Icon::FileAstro => "Astro file",
            Icon::FileNotebook => "Notebook file",
            Icon::FileDocker => "Docker file",
            Icon::FileMake => "Makefile",
            Icon::FileGit => "Git file",
            Icon::FileEnv => "Environment file",
            Icon::FileDatabase => "Database file",
            Icon::FileArchive => "Archive file",
            Icon::FilePdf => "PDF file",
            Icon::FileAudio => "Audio file",
            Icon::FileVideo => "Video file",
            Icon::FileFont => "Font file",
            Icon::FileDiff => "Diff file",
            Icon::FileTex => "LaTeX file",
            Icon::FileKey => "Key file",
            Icon::FileBinary => "Binary file",
            Icon::Image => "Image",
            Icon::Check => "Accept",
            Icon::List => "List",
            Icon::Sliders => "Manage models",
            Icon::Play => "Run",
            Icon::Terminal => "Terminal",
            Icon::Branch => "Branch",
            Icon::Dot => "Status",
            Icon::Home => "Home",
            Icon::Search => "Search",
            Icon::Globe => "Browser",
            Icon::ChevronDown => "Expand",
            Icon::ChevronRight => "Collapse",
            Icon::Gear => "Settings",
            Icon::Grid => "Tools",
            Icon::Panel => "Toggle panel",
            Icon::ChatPanel => "Toggle chat panel",
            Icon::Edit => "Edit",
            Icon::Help => "Help",
            Icon::Alert => "Problem",
            Icon::Minimize => "Minimize",
            Icon::Maximize => "Maximize",
            Icon::Restore => "Restore",
        }
    }

    /// The glyph for a file name, chosen by extension (and a few well-known
    /// extensionless names). Falls back to the plain page for unknown types.
    pub fn for_file(name: &str) -> Icon {
        let lower = name.to_ascii_lowercase();
        let base = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
        match base {
            "dockerfile" | "containerfile" | ".dockerignore" => return Icon::FileDocker,
            "makefile" | "gnumakefile" | "cmakelists.txt" | "justfile" | "meson.build" => {
                return Icon::FileMake
            }
            "gemfile" | "rakefile" | "vagrantfile" | "brewfile" | "podfile" | "fastfile" => {
                return Icon::FileRuby
            }
            "package-lock.json"
            | "npm-shrinkwrap.json"
            | "composer.lock"
            | "cargo.lock"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "poetry.lock"
            | "pipfile.lock"
            | "flake.lock" => return Icon::FileLock,
            "go.mod" | "go.sum" | "go.work" => return Icon::FileGo,
            "readme" => return Icon::FileMarkdown,
            "license" | "licence" | "copying" | "notice" | "authors" | "contributors"
            | "changelog" | "codeowners" => return Icon::FileText,
            _ => {}
        }
        if base == ".env" || base.starts_with(".env.") {
            return Icon::FileEnv;
        }
        if base.starts_with(".git") {
            return Icon::FileGit;
        }
        if matches!(
            base,
            ".editorconfig"
                | ".npmrc"
                | ".yarnrc"
                | ".prettierrc"
                | ".prettierignore"
                | ".eslintrc"
                | ".babelrc"
                | ".stylelintrc"
                | ".nvmrc"
                | ".browserslistrc"
        ) {
            return Icon::FileConfig;
        }
        let extension = base.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
        match extension {
            "json" | "jsonc" | "json5" | "geojson" | "ndjson" | "jsonl" | "webmanifest" => {
                Icon::FileJson
            }
            "yaml" | "yml" => Icon::FileYaml,
            "py" | "pyi" | "pyw" | "pyx" => Icon::FilePython,
            "html" | "htm" | "xhtml" => Icon::FileHtml,
            "css" | "scss" | "sass" | "less" => Icon::FileCss,
            "js" | "mjs" | "cjs" | "jsx" => Icon::FileJs,
            "ts" | "tsx" | "mts" | "cts" => Icon::FileTs,
            "rs" => Icon::FileRust,
            "md" | "markdown" | "mdx" => Icon::FileMarkdown,
            "sh" | "bash" | "zsh" | "fish" | "ksh" | "ps1" | "psm1" | "psd1" | "bat" | "cmd" => {
                Icon::FileShell
            }
            "toml" | "ini" | "cfg" | "conf" | "properties" | "rc" => Icon::FileConfig,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "hh" | "m" | "mm" | "ino" => {
                Icon::FileCLike
            }
            "sql" => Icon::FileSql,
            "xml" | "xsl" | "xslt" | "xaml" | "plist" | "xsd" | "wsdl" => Icon::FileXml,
            "lock" => Icon::FileLock,
            "log" => Icon::FileLog,
            "txt" | "text" | "rst" | "adoc" | "asciidoc" | "org" => Icon::FileText,
            "csv" | "tsv" => Icon::FileCsv,
            "go" => Icon::FileGo,
            "rb" | "rake" | "gemspec" | "ru" => Icon::FileRuby,
            "java" | "jsp" => Icon::FileJava,
            "kt" | "kts" => Icon::FileKotlin,
            "cs" | "csx" => Icon::FileCSharp,
            "php" | "phtml" | "php3" | "php4" | "php5" | "phps" => Icon::FilePhp,
            "swift" => Icon::FileSwift,
            "lua" => Icon::FileLua,
            "pl" | "pm" | "pod" => Icon::FilePerl,
            "r" | "rmd" => Icon::FileR,
            "scala" | "sc" => Icon::FileScala,
            "dart" => Icon::FileDart,
            "ex" | "exs" => Icon::FileElixir,
            "erl" | "hrl" | "escript" => Icon::FileErlang,
            "hs" | "lhs" => Icon::FileHaskell,
            "clj" | "cljs" | "cljc" | "edn" => Icon::FileClojure,
            "fs" | "fsi" | "fsx" | "fsscript" => Icon::FileFSharp,
            "zig" => Icon::FileZig,
            "asm" | "s" | "nasm" => Icon::FileAssembly,
            "jl" => Icon::FileJulia,
            "sol" => Icon::FileSolidity,
            "graphql" | "gql" => Icon::FileGraphql,
            "proto" => Icon::FileProto,
            "tf" | "tfvars" | "hcl" => Icon::FileTerraform,
            "nix" => Icon::FileNix,
            "groovy" | "gradle" => Icon::FileGroovy,
            "vue" => Icon::FileVue,
            "svelte" => Icon::FileSvelte,
            "astro" => Icon::FileAstro,
            "ipynb" => Icon::FileNotebook,
            "mk" | "mak" | "cmake" => Icon::FileMake,
            "env" => Icon::FileEnv,
            "db" | "sqlite" | "sqlite3" | "db3" | "mdb" | "accdb" => Icon::FileDatabase,
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "zst" | "lz4" | "jar"
            | "war" | "whl" | "nupkg" | "apk" | "ipa" | "deb" | "rpm" | "iso" | "dmg" => {
                Icon::FileArchive
            }
            "pdf" => Icon::FilePdf,
            "mp3" | "wav" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "opus" | "mid" | "midi"
            | "wma" | "aiff" | "aif" => Icon::FileAudio,
            "mp4" | "m4v" | "mov" | "mkv" | "avi" | "webm" | "wmv" | "flv" | "mpg" | "mpeg"
            | "3gp" | "ogv" => Icon::FileVideo,
            "ttf" | "otf" | "woff" | "woff2" | "eot" => Icon::FileFont,
            "diff" | "patch" => Icon::FileDiff,
            "tex" | "ltx" | "sty" | "cls" | "bib" | "dtx" | "ins" => Icon::FileTex,
            "pem" | "key" | "crt" | "cer" | "p12" | "pfx" | "pub" | "asc" | "gpg" | "der" => {
                Icon::FileKey
            }
            "exe" | "dll" | "so" | "dylib" | "bin" | "o" | "obj" | "a" | "lib" | "class"
            | "pyc" | "pyo" | "wasm" | "node" | "out" => Icon::FileBinary,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tif" | "tiff"
            | "avif" | "heic" | "psd" | "ai" | "raw" => Icon::Image,
            _ => Icon::File,
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry, authored on the 24x24 grid
// ---------------------------------------------------------------------------

/// One drawing primitive in the 24-space. Strokes are always 2 units wide.
enum Prim {
    /// A polyline; `true` joins the last point back to the first.
    Stroke(Vec<(f32, f32)>, bool),
    /// A circular arc: centre, radius, start angle, end angle.
    Arc((f32, f32), f32, f32, f32),
    /// A full circle, stroked.
    Ring((f32, f32), f32),
    /// A filled disc.
    Disc((f32, f32), f32),
    /// A filled polygon (convex).
    Fill(Vec<(f32, f32)>),
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<(f32, f32)> {
    vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
}

/// The shared page outline (body + folded corner) for file-type glyphs.
fn page() -> Vec<Prim> {
    vec![
        Prim::Stroke(
            vec![
                (6.0, 3.0),
                (14.0, 3.0),
                (19.0, 8.0),
                (19.0, 21.0),
                (6.0, 21.0),
                (6.0, 3.0),
            ],
            false,
        ),
        Prim::Stroke(vec![(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)], false),
    ]
}

/// A page with a small type mark drawn inside it.
fn page_with(marks: Vec<Prim>) -> Vec<Prim> {
    let mut prims = page();
    prims.extend(marks);
    prims
}

fn stroke(points: &[(f32, f32)]) -> Prim {
    Prim::Stroke(points.to_vec(), false)
}

fn closed(points: &[(f32, f32)]) -> Prim {
    Prim::Stroke(points.to_vec(), true)
}

fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Prim {
    stroke(&[(x0, y0), (x1, y1)])
}

fn boxed(x0: f32, y0: f32, x1: f32, y1: f32) -> Prim {
    Prim::Stroke(rect(x0, y0, x1, y1), true)
}

/// Points along an ellipse arc, for the database cylinder.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32) -> Vec<(f32, f32)> {
    let steps = 28;
    (0..=steps)
        .map(|step| {
            let angle = a0 + (a1 - a0) * (step as f32 / steps as f32);
            (cx + rx * angle.cos(), cy + ry * angle.sin())
        })
        .collect()
}

fn primitives(icon: Icon) -> Vec<Prim> {
    use Prim::*;
    match icon {
        Icon::Chat => vec![Stroke(
            vec![
                (4.0, 4.5),
                (20.0, 4.5),
                (20.0, 15.0),
                (8.5, 15.0),
                (4.0, 19.5),
                (4.0, 4.5),
            ],
            false,
        )],
        Icon::Plus => vec![
            Stroke(vec![(12.0, 4.5), (12.0, 19.5)], false),
            Stroke(vec![(4.5, 12.0), (19.5, 12.0)], false),
        ],
        Icon::ArrowUp => vec![
            Stroke(vec![(12.0, 19.5), (12.0, 5.0)], false),
            Stroke(vec![(5.5, 11.5), (12.0, 5.0), (18.5, 11.5)], false),
        ],
        Icon::ArrowLeft => vec![
            Stroke(vec![(19.5, 12.0), (5.0, 12.0)], false),
            Stroke(vec![(11.5, 5.5), (5.0, 12.0), (11.5, 18.5)], false),
        ],
        Icon::ArrowRight => vec![
            Stroke(vec![(4.5, 12.0), (19.0, 12.0)], false),
            Stroke(vec![(12.5, 5.5), (19.0, 12.0), (12.5, 18.5)], false),
        ],
        Icon::Stop => vec![Fill(rect(6.0, 6.0, 18.0, 18.0))],
        Icon::Close => vec![
            Stroke(vec![(6.0, 6.0), (18.0, 18.0)], false),
            Stroke(vec![(18.0, 6.0), (6.0, 18.0)], false),
        ],
        Icon::Refresh => {
            let r = 7.5;
            let a1 = 4.5_f32;
            let (ex, ey) = (12.0 + r * a1.cos(), 12.0 + r * a1.sin());
            let (tx, ty) = (-a1.sin(), a1.cos());
            let (nx, ny) = (a1.cos(), a1.sin());
            vec![
                Arc((12.0, 12.0), r, -0.6, a1),
                Fill(vec![
                    (ex + tx * 4.2, ey + ty * 4.2),
                    (ex + nx * 2.6, ey + ny * 2.6),
                    (ex - nx * 2.6, ey - ny * 2.6),
                ]),
            ]
        }
        Icon::Folder => vec![Stroke(
            vec![
                (3.0, 19.0),
                (3.0, 5.5),
                (10.0, 5.5),
                (12.0, 8.0),
                (21.0, 8.0),
                (21.0, 19.0),
                (3.0, 19.0),
            ],
            false,
        )],
        Icon::FolderPlus => vec![
            Stroke(
                vec![
                    (3.0, 19.0),
                    (3.0, 5.5),
                    (10.0, 5.5),
                    (12.0, 8.0),
                    (21.0, 8.0),
                    (21.0, 19.0),
                    (3.0, 19.0),
                ],
                false,
            ),
            // A plus inside the folder body: "add to / create".
            Stroke(vec![(15.0, 13.5), (15.0, 17.5)], false),
            Stroke(vec![(13.0, 15.5), (17.0, 15.5)], false),
        ],
        Icon::File => vec![
            Stroke(
                vec![
                    (6.0, 3.0),
                    (14.0, 3.0),
                    (19.0, 8.0),
                    (19.0, 21.0),
                    (6.0, 21.0),
                    (6.0, 3.0),
                ],
                false,
            ),
            Stroke(vec![(14.0, 3.0), (14.0, 8.0), (19.0, 8.0)], false),
        ],
        Icon::FileJson => page_with(vec![
            // Curly braces.
            Stroke(
                vec![
                    (10.5, 9.5),
                    (9.6, 10.4),
                    (9.6, 11.4),
                    (8.7, 12.5),
                    (9.6, 13.6),
                    (9.6, 14.6),
                    (10.5, 15.5),
                ],
                false,
            ),
            Stroke(
                vec![
                    (13.5, 9.5),
                    (14.4, 10.4),
                    (14.4, 11.4),
                    (15.3, 12.5),
                    (14.4, 13.6),
                    (14.4, 14.6),
                    (13.5, 15.5),
                ],
                false,
            ),
        ]),
        Icon::FileYaml => page_with(vec![
            // A "Y".
            Stroke(vec![(8.5, 9.5), (12.0, 13.5), (15.5, 9.5)], false),
            Stroke(vec![(12.0, 13.5), (12.0, 17.0)], false),
        ]),
        Icon::FilePython => page_with(vec![
            // Two interlocking snakes.
            Ring((10.2, 11.6), 2.2),
            Ring((13.8, 14.4), 2.2),
            Disc((9.3, 10.7), 0.55),
            Disc((14.7, 15.3), 0.55),
        ]),
        Icon::FileHtml => page_with(vec![
            // Angle brackets.
            Stroke(vec![(10.0, 9.5), (6.9, 12.5), (10.0, 15.5)], false),
            Stroke(vec![(14.0, 9.5), (17.1, 12.5), (14.0, 15.5)], false),
        ]),
        Icon::FileCss => page_with(vec![
            // A color hash.
            Stroke(vec![(10.1, 9.5), (9.0, 17.5)], false),
            Stroke(vec![(14.1, 9.5), (13.0, 17.5)], false),
            Stroke(vec![(8.5, 12.0), (15.7, 12.0)], false),
            Stroke(vec![(8.1, 15.0), (15.3, 15.0)], false),
        ]),
        Icon::FileJs => page_with(vec![
            // A lightning bolt.
            Fill(vec![
                (13.5, 9.0),
                (9.4, 13.6),
                (12.0, 13.6),
                (10.5, 17.6),
                (14.6, 12.9),
                (12.0, 12.9),
            ]),
        ]),
        Icon::FileTs => page_with(vec![
            // A "T".
            Stroke(vec![(8.5, 10.0), (15.5, 10.0)], false),
            Stroke(vec![(12.0, 10.0), (12.0, 17.0)], false),
        ]),
        Icon::FileRust => {
            let mut marks = vec![Ring((12.0, 13.4), 2.8)];
            for index in 0..4 {
                let angle = (index as f32) / 4.0 * TAU + PI / 4.0;
                let (sin, cos) = angle.sin_cos();
                marks.push(Stroke(
                    vec![
                        (12.0 + cos * 2.6, 13.4 + sin * 2.6),
                        (12.0 + cos * 4.3, 13.4 + sin * 4.3),
                    ],
                    false,
                ));
            }
            page_with(marks)
        }
        Icon::FileMarkdown => page_with(vec![
            // An "M".
            Stroke(
                vec![
                    (8.5, 17.0),
                    (8.5, 10.0),
                    (12.0, 14.0),
                    (15.5, 10.0),
                    (15.5, 17.0),
                ],
                false,
            ),
        ]),
        Icon::FileShell => page_with(vec![
            Stroke(vec![(9.0, 10.0), (12.5, 12.7), (9.0, 15.4)], false),
            Stroke(vec![(13.5, 15.4), (16.5, 15.4)], false),
        ]),
        Icon::FileConfig => page_with(vec![
            // Square brackets, like a config table.
            Stroke(
                vec![(10.5, 9.5), (8.6, 9.5), (8.6, 16.5), (10.5, 16.5)],
                false,
            ),
            Stroke(
                vec![(13.5, 9.5), (15.4, 9.5), (15.4, 16.5), (13.5, 16.5)],
                false,
            ),
        ]),
        Icon::FileCLike => page_with(vec![
            // Two plus signs.
            Stroke(vec![(9.4, 10.0), (9.4, 14.0)], false),
            Stroke(vec![(7.4, 12.0), (11.4, 12.0)], false),
            Stroke(vec![(14.6, 12.0), (14.6, 16.0)], false),
            Stroke(vec![(12.6, 14.0), (16.6, 14.0)], false),
        ]),
        Icon::FileSql => page_with(vec![
            // A table with rows.
            Stroke(rect(8.6, 9.5, 15.4, 17.5), true),
            Stroke(vec![(8.6, 12.5), (15.4, 12.5)], false),
            Stroke(vec![(8.6, 15.5), (15.4, 15.5)], false),
        ]),
        Icon::FileXml => page_with(vec![
            Stroke(vec![(9.5, 9.5), (6.8, 13.0), (9.5, 16.5)], false),
            Stroke(vec![(14.5, 9.5), (17.2, 13.0), (14.5, 16.5)], false),
            Stroke(vec![(13.3, 9.2), (10.9, 16.8)], false),
        ]),
        Icon::FileLock => page_with(vec![
            Stroke(rect(9.0, 12.5, 15.0, 17.5), true),
            Arc((12.0, 10.5), 2.4, PI, TAU),
        ]),
        Icon::FileLog => page_with(vec![
            Disc((9.2, 10.5), 0.6),
            Stroke(vec![(11.0, 10.5), (15.5, 10.5)], false),
            Disc((9.2, 13.5), 0.6),
            Stroke(vec![(11.0, 13.5), (15.5, 13.5)], false),
            Disc((9.2, 16.5), 0.6),
            Stroke(vec![(11.0, 16.5), (14.0, 16.5)], false),
        ]),
        Icon::FileText => page_with(vec![
            Stroke(vec![(8.6, 10.5), (15.4, 10.5)], false),
            Stroke(vec![(8.6, 13.5), (15.4, 13.5)], false),
            Stroke(vec![(8.6, 16.5), (12.6, 16.5)], false),
        ]),
        Icon::FileCsv => page_with(vec![
            Stroke(rect(8.6, 9.5, 15.4, 17.5), true),
            Stroke(vec![(8.6, 12.5), (15.4, 12.5)], false),
            Stroke(vec![(12.0, 9.5), (12.0, 17.5)], false),
        ]),
        Icon::FileGo => page_with(vec![
            Ring((12.0, 13.4), 4.0),
            Stroke(vec![(12.0, 13.4), (16.0, 13.4)], false),
        ]),
        Icon::FileRuby => page_with(vec![Fill(vec![
            (12.0, 9.0),
            (15.6, 12.8),
            (12.0, 17.6),
            (8.4, 12.8),
        ])]),
        Icon::FileJava => page_with(vec![
            stroke(&[(11.8, 9.8), (16.0, 9.8)]),
            stroke(&[
                (14.0, 9.8),
                (14.0, 15.0),
                (13.3, 16.5),
                (11.8, 17.2),
                (10.4, 16.9),
                (9.6, 15.6),
            ]),
        ]),
        Icon::FileKotlin => page_with(vec![
            stroke(&[(10.0, 9.8), (10.0, 17.2)]),
            stroke(&[(14.8, 9.8), (10.4, 13.8)]),
            stroke(&[(11.6, 12.6), (15.0, 17.2)]),
        ]),
        Icon::FileCSharp => page_with(vec![stroke(&[
            (15.2, 11.1),
            (14.1, 9.9),
            (12.3, 9.4),
            (10.6, 10.1),
            (9.7, 11.7),
            (9.7, 14.5),
            (10.5, 16.1),
            (12.1, 17.0),
            (13.9, 16.9),
            (15.2, 15.6),
        ])]),
        Icon::FilePhp => page_with(vec![
            stroke(&[(10.2, 17.4), (10.2, 9.8)]),
            stroke(&[
                (10.2, 9.8),
                (13.8, 9.8),
                (15.2, 10.8),
                (15.0, 12.4),
                (13.6, 13.5),
                (10.2, 13.5),
            ]),
        ]),
        // A swift "S" swoop.
        Icon::FileSwift => page_with(vec![stroke(&[
            (15.0, 10.4),
            (13.5, 9.3),
            (11.4, 9.3),
            (10.0, 10.3),
            (10.0, 11.7),
            (11.0, 12.7),
            (13.0, 13.1),
            (14.5, 13.8),
            (15.1, 15.0),
            (14.7, 16.2),
            (13.3, 17.1),
            (11.3, 17.2),
            (9.6, 16.4),
        ])]),
        Icon::FileLua => page_with(vec![Ring((12.0, 13.6), 3.1), Disc((14.5, 10.5), 0.95)]),
        Icon::FilePerl => page_with(vec![Ring((12.0, 13.4), 3.2), Disc((12.0, 13.4), 0.9)]),
        Icon::FileR => page_with(vec![
            stroke(&[
                (10.0, 17.4),
                (10.0, 9.8),
                (13.4, 9.8),
                (14.9, 10.7),
                (15.1, 12.1),
                (14.1, 13.2),
                (10.2, 13.4),
            ]),
            stroke(&[(12.2, 13.4), (15.4, 17.4)]),
        ]),
        Icon::FileScala => page_with(vec![
            stroke(&[(9.5, 10.4), (13.0, 13.4), (9.5, 16.4)]),
            stroke(&[(12.6, 10.4), (16.1, 13.4), (12.6, 16.4)]),
        ]),
        Icon::FileDart => page_with(vec![
            stroke(&[(9.8, 16.8), (15.2, 11.4)]),
            stroke(&[(11.4, 10.2), (15.6, 10.0), (15.4, 14.2)]),
        ]),
        Icon::FileElixir => page_with(vec![
            Fill(vec![(12.0, 9.0), (15.2, 14.2), (8.8, 14.2)]),
            Disc((12.0, 14.2), 3.2),
        ]),
        Icon::FileErlang => page_with(vec![
            stroke(&[(14.8, 9.8), (10.2, 9.8), (10.2, 17.2), (14.8, 17.2)]),
            stroke(&[(10.2, 13.4), (14.0, 13.4)]),
        ]),
        // A lowercase lambda.
        Icon::FileHaskell => page_with(vec![
            stroke(&[(14.6, 9.8), (9.4, 17.2)]),
            stroke(&[(11.6, 13.8), (15.2, 17.2)]),
        ]),
        Icon::FileClojure => page_with(vec![
            stroke(&[
                (11.1, 9.5),
                (10.0, 10.4),
                (9.4, 12.0),
                (9.4, 14.8),
                (10.0, 16.4),
                (11.1, 17.3),
            ]),
            stroke(&[
                (12.9, 9.5),
                (14.0, 10.4),
                (14.6, 12.0),
                (14.6, 14.8),
                (14.0, 16.4),
                (12.9, 17.3),
            ]),
        ]),
        Icon::FileFSharp => page_with(vec![
            stroke(&[(10.2, 17.2), (10.2, 9.8), (14.8, 9.8)]),
            stroke(&[(10.2, 13.4), (14.0, 13.4)]),
        ]),
        Icon::FileZig => page_with(vec![stroke(&[
            (9.8, 9.8),
            (14.8, 9.8),
            (9.8, 17.2),
            (14.8, 17.2),
        ])]),
        Icon::FileAssembly => page_with(vec![
            boxed(9.4, 10.4, 14.6, 15.6),
            line(10.8, 8.9, 10.8, 10.4),
            line(13.2, 8.9, 13.2, 10.4),
            line(10.8, 15.6, 10.8, 17.1),
            line(13.2, 15.6, 13.2, 17.1),
        ]),
        Icon::FileJulia => page_with(vec![
            Disc((12.0, 10.1), 1.05),
            Disc((9.8, 14.3), 1.05),
            Disc((14.2, 14.3), 1.05),
        ]),
        Icon::FileSolidity => page_with(vec![closed(&[
            (12.0, 9.0),
            (15.3, 12.8),
            (12.0, 17.4),
            (8.7, 12.8),
        ])]),
        Icon::FileGraphql => page_with(vec![
            stroke(&[(12.0, 9.8), (9.2, 15.8)]),
            stroke(&[(9.2, 15.8), (14.8, 15.8)]),
            stroke(&[(14.8, 15.8), (12.0, 9.8)]),
            Disc((12.0, 9.8), 1.15),
            Disc((9.2, 15.8), 1.15),
            Disc((14.8, 15.8), 1.15),
        ]),
        Icon::FileProto => page_with(vec![
            boxed(8.8, 9.6, 11.8, 12.6),
            boxed(12.2, 14.0, 15.2, 17.0),
            stroke(&[(11.6, 12.4), (12.6, 14.2)]),
        ]),
        Icon::FileTerraform => page_with(vec![
            closed(&[(9.2, 10.4), (13.4, 9.2), (14.6, 11.2), (10.4, 12.4)]),
            closed(&[(9.2, 14.8), (13.4, 13.6), (14.6, 15.6), (10.4, 16.8)]),
        ]),
        Icon::FileNix => page_with(vec![
            line(8.2, 13.4, 15.8, 13.4),
            line(10.1, 10.1, 13.9, 16.7),
            line(13.9, 10.1, 10.1, 16.7),
        ]),
        Icon::FileGroovy => page_with(vec![stroke(&[
            (15.2, 11.4),
            (14.0, 10.0),
            (12.2, 9.5),
            (10.5, 10.2),
            (9.6, 11.8),
            (9.6, 14.6),
            (10.5, 16.3),
            (12.2, 17.1),
            (14.0, 16.9),
            (15.2, 15.8),
            (15.2, 13.6),
            (12.8, 13.6),
        ])]),
        Icon::FileVue => page_with(vec![
            stroke(&[(9.0, 10.0), (12.0, 16.0), (15.0, 10.0)]),
            stroke(&[(10.7, 10.0), (12.0, 12.4), (13.3, 10.0)]),
        ]),
        // An outlined flame, close to Svelte's mark.
        Icon::FileSvelte => page_with(vec![closed(&[
            (12.0, 9.2),
            (13.0, 11.3),
            (14.5, 12.8),
            (15.1, 14.6),
            (14.8, 16.1),
            (13.6, 17.1),
            (12.0, 17.4),
            (10.3, 16.9),
            (9.2, 15.4),
            (9.0, 13.7),
            (10.3, 11.9),
            (11.5, 10.6),
        ])]),
        Icon::FileAstro => page_with(vec![Fill(vec![
            (12.0, 9.0),
            (13.0, 12.0),
            (16.0, 13.0),
            (13.0, 14.0),
            (12.0, 17.0),
            (11.0, 14.0),
            (8.0, 13.0),
            (11.0, 12.0),
        ])]),
        Icon::FileNotebook => page_with(vec![stroke(&[
            (9.8, 17.2),
            (9.8, 9.8),
            (14.4, 17.2),
            (14.4, 9.8),
        ])]),
        Icon::FileDocker => page_with(vec![
            boxed(8.6, 12.0, 10.8, 14.6),
            boxed(11.0, 12.0, 13.2, 14.6),
            boxed(13.4, 12.0, 15.6, 14.6),
            boxed(11.0, 9.4, 13.2, 11.8),
        ]),
        // A hammer: a long head across a diagonal handle.
        Icon::FileMake => page_with(vec![
            closed(&[(11.9, 9.9), (10.8, 11.0), (14.0, 14.2), (15.1, 13.1)]),
            stroke(&[(12.2, 13.0), (9.4, 17.2)]),
        ]),
        Icon::FileGit => page_with(vec![
            Ring((10.2, 10.4), 1.4),
            Ring((10.2, 16.8), 1.4),
            Ring((14.6, 10.4), 1.4),
            stroke(&[(10.2, 11.8), (10.2, 15.4)]),
            stroke(&[(11.6, 10.4), (13.2, 10.4)]),
        ]),
        // A "$" for environment variables.
        Icon::FileEnv => page_with(vec![
            stroke(&[(12.0, 8.9), (12.0, 17.8)]),
            stroke(&[
                (14.6, 10.8),
                (13.2, 9.8),
                (11.4, 9.8),
                (10.0, 10.7),
                (9.9, 12.0),
                (11.0, 12.9),
                (13.0, 13.4),
                (14.5, 14.2),
                (14.7, 15.4),
                (13.6, 16.6),
                (11.8, 17.1),
                (10.1, 16.5),
            ]),
        ]),
        Icon::FileDatabase => page_with(vec![
            Stroke(ellipse(12.0, 10.8, 3.4, 1.35, 0.0, TAU), true),
            line(8.6, 10.8, 8.6, 15.8),
            line(15.4, 10.8, 15.4, 15.8),
            Stroke(ellipse(12.0, 15.8, 3.4, 1.35, 0.0, PI), false),
            Stroke(ellipse(12.0, 13.3, 3.4, 1.35, 0.0, PI), false),
        ]),
        Icon::FileArchive => page_with(vec![
            stroke(&[
                (11.4, 9.4),
                (12.6, 10.4),
                (11.4, 11.4),
                (12.6, 12.4),
                (11.4, 13.4),
                (12.6, 14.4),
            ]),
            boxed(11.2, 15.6, 12.8, 17.6),
        ]),
        Icon::FilePdf => page_with(vec![closed(&[
            (10.4, 9.4),
            (13.8, 9.4),
            (13.8, 17.4),
            (12.1, 15.6),
            (10.4, 17.4),
        ])]),
        Icon::FileAudio => page_with(vec![
            Disc((9.8, 15.8), 1.9),
            stroke(&[(11.7, 15.8), (11.7, 9.4)]),
            stroke(&[(11.7, 9.4), (13.4, 9.9), (14.7, 11.1), (14.9, 12.8)]),
        ]),
        Icon::FileVideo => page_with(vec![Fill(vec![(10.2, 10.2), (15.2, 13.4), (10.2, 16.6)])]),
        Icon::FileFont => page_with(vec![
            stroke(&[(8.8, 17.2), (10.9, 10.0), (13.0, 17.2)]),
            stroke(&[(9.5, 14.6), (12.3, 14.6)]),
            Ring((14.6, 15.2), 1.5),
            stroke(&[(16.1, 13.6), (16.1, 17.2)]),
        ]),
        Icon::FileDiff => page_with(vec![
            stroke(&[(11.2, 9.6), (11.2, 12.4)]),
            stroke(&[(9.8, 11.0), (12.6, 11.0)]),
            stroke(&[(9.8, 15.6), (14.4, 15.6)]),
        ]),
        Icon::FileTex => page_with(vec![
            stroke(&[(9.4, 10.0), (13.2, 10.0)]),
            stroke(&[(11.3, 10.0), (11.3, 17.2)]),
            stroke(&[(13.8, 13.2), (15.8, 17.0)]),
            stroke(&[(15.8, 13.2), (13.8, 17.0)]),
        ]),
        Icon::FileKey => page_with(vec![
            Ring((10.0, 13.4), 2.3),
            stroke(&[(12.3, 13.4), (15.8, 13.4)]),
            stroke(&[(14.3, 13.4), (14.3, 15.4)]),
            stroke(&[(15.6, 13.4), (15.6, 15.4)]),
        ]),
        Icon::FileBinary => page_with(vec![
            Ring((10.0, 13.2), 1.9),
            stroke(&[(13.5, 11.4), (14.7, 10.2), (14.7, 16.4)]),
            stroke(&[(13.4, 16.4), (16.0, 16.4)]),
        ]),
        Icon::Image => vec![
            Stroke(
                vec![
                    (3.5, 5.0),
                    (20.5, 5.0),
                    (20.5, 19.0),
                    (3.5, 19.0),
                    (3.5, 5.0),
                ],
                false,
            ),
            Stroke(
                vec![
                    (3.5, 16.5),
                    (9.0, 11.5),
                    (13.0, 15.0),
                    (16.5, 12.0),
                    (20.5, 16.0),
                ],
                false,
            ),
            Disc((16.0, 8.5), 1.5),
        ],
        Icon::Check => vec![Stroke(vec![(5.0, 12.5), (10.0, 17.5), (19.0, 6.5)], false)],
        Icon::List => {
            let mut v = Vec::new();
            for y in [6.5, 12.0, 17.5] {
                v.push(Stroke(vec![(9.5, y), (20.0, y)], false));
                v.push(Disc((5.0, y), 1.0));
            }
            v
        }
        Icon::Sliders => vec![
            Stroke(vec![(3.0, 8.0), (21.0, 8.0)], false),
            Stroke(vec![(3.0, 16.0), (21.0, 16.0)], false),
            Disc((15.0, 8.0), 2.9),
            Disc((9.0, 16.0), 2.9),
        ],
        Icon::Play => vec![Fill(vec![(8.0, 4.5), (19.0, 12.0), (8.0, 19.5)])],
        Icon::Terminal => vec![
            Stroke(rect(3.0, 4.0, 21.0, 20.0), true),
            Stroke(vec![(7.0, 9.0), (10.0, 12.0), (7.0, 15.0)], false),
            Stroke(vec![(12.5, 15.0), (16.5, 15.0)], false),
        ],
        Icon::Branch => vec![
            Ring((6.0, 6.0), 3.0),
            Ring((6.0, 18.0), 3.0),
            Ring((18.0, 6.0), 3.0),
            Stroke(vec![(6.0, 9.0), (6.0, 15.0)], false),
            Arc((9.0, 9.0), 9.0, 0.0, FRAC_PI_2),
        ],
        Icon::Dot => vec![Disc((12.0, 12.0), 3.8)],
        Icon::Home => vec![
            Stroke(vec![(3.0, 11.0), (12.0, 3.5), (21.0, 11.0)], false),
            Stroke(
                vec![(5.5, 9.5), (5.5, 20.5), (18.5, 20.5), (18.5, 9.5)],
                false,
            ),
            Stroke(
                vec![(9.5, 20.5), (9.5, 14.5), (14.5, 14.5), (14.5, 20.5)],
                false,
            ),
        ],
        Icon::Search => vec![
            Ring((10.5, 10.5), 6.2),
            Stroke(vec![(15.0, 15.0), (20.5, 20.5)], false),
        ],
        Icon::Globe => {
            // A circle, the equator, and one meridian ellipse.
            let steps = 40;
            let mut meridian = Vec::with_capacity(steps);
            for step in 0..steps {
                let theta = (step as f32) / (steps as f32) * TAU;
                meridian.push((12.0 + 4.3 * theta.sin(), 12.0 - 9.0 * theta.cos()));
            }
            vec![
                Ring((12.0, 12.0), 9.0),
                Stroke(vec![(3.0, 12.0), (21.0, 12.0)], false),
                Stroke(meridian, true),
            ]
        }
        Icon::ChevronDown => vec![Stroke(vec![(6.0, 9.5), (12.0, 15.5), (18.0, 9.5)], false)],
        Icon::ChevronRight => vec![Stroke(vec![(9.5, 6.0), (15.5, 12.0), (9.5, 18.0)], false)],
        Icon::Gear => {
            // A clean cog: an outer ring, eight short radial teeth and a hub.
            let mut prims = vec![Ring((12.0, 12.0), 6.5)];
            let teeth = 8;
            for index in 0..teeth {
                let angle = (index as f32) / (teeth as f32) * TAU;
                let (sin, cos) = angle.sin_cos();
                prims.push(Stroke(
                    vec![
                        (12.0 + cos * 6.2, 12.0 + sin * 6.2),
                        (12.0 + cos * 9.6, 12.0 + sin * 9.6),
                    ],
                    false,
                ));
            }
            prims.push(Ring((12.0, 12.0), 2.5));
            prims
        }
        Icon::Grid => vec![
            Fill(rect(5.0, 5.0, 10.0, 10.0)),
            Fill(rect(14.0, 5.0, 19.0, 10.0)),
            Fill(rect(5.0, 14.0, 10.0, 19.0)),
            Fill(rect(14.0, 14.0, 19.0, 19.0)),
        ],
        Icon::Panel => vec![
            Stroke(rect(3.5, 4.5, 20.5, 19.5), true),
            Stroke(vec![(15.0, 4.5), (15.0, 19.5)], false),
        ],
        // The chat side panel: a framed body with a left column and a small
        // collapse chevron pointing into that column (distinct from `Panel`,
        // whose divider is on the right, and from the chat bubble).
        Icon::ChatPanel => vec![
            Stroke(rect(3.5, 4.5, 20.5, 19.5), true),
            Stroke(vec![(9.5, 4.5), (9.5, 19.5)], false),
            Stroke(vec![(16.6, 9.7), (13.9, 12.0), (16.6, 14.3)], false),
        ],
        Icon::Edit => vec![
            Stroke(
                vec![
                    (4.0, 20.0),
                    (4.6, 16.0),
                    (16.0, 4.6),
                    (19.4, 8.0),
                    (8.0, 19.4),
                    (4.0, 20.0),
                ],
                false,
            ),
            Stroke(vec![(14.6, 6.0), (18.0, 9.4)], false),
        ],
        Icon::Help => vec![
            Ring((12.0, 12.0), 8.6),
            // The "?" hook: over the top, then down to a dot.
            Arc((12.0, 9.6), 3.0, PI, TAU),
            Stroke(vec![(15.0, 9.6), (12.0, 12.4), (12.0, 13.2)], false),
            Disc((12.0, 16.3), 0.95),
        ],
        Icon::Alert => vec![
            Stroke(
                vec![(12.0, 3.5), (21.0, 20.0), (3.0, 20.0), (12.0, 3.5)],
                false,
            ),
            Stroke(vec![(12.0, 9.5), (12.0, 14.0)], false),
            Disc((12.0, 17.0), 0.85),
        ],
        Icon::Minimize => vec![Stroke(vec![(6.0, 12.0), (18.0, 12.0)], false)],
        Icon::Maximize => vec![Stroke(rect(4.5, 4.5, 19.5, 19.5), true)],
        Icon::Restore => vec![
            Stroke(rect(8.0, 8.0, 21.0, 21.0), true),
            Stroke(vec![(16.0, 4.0), (4.0, 4.0), (4.0, 16.0)], false),
        ],
    }
}

// ---------------------------------------------------------------------------
// Software rasterizer
// ---------------------------------------------------------------------------

/// The primitives above, transformed into the (supersampled) pixel space.
enum PxPrim {
    Stroke(Vec<(f32, f32)>, bool),
    Arc((f32, f32), f32, f32, f32),
    Ring((f32, f32), f32),
    Disc((f32, f32), f32),
    Fill(Vec<(f32, f32)>),
}

fn distance_to_segment(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let (wx, wy) = (p.0 - a.0, p.1 - a.1);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (dx, dy) = (wx - vx * t, wy - vy * t);
    (dx * dx + dy * dy).sqrt()
}

fn distance_to_arc(c: (f32, f32), r: f32, a0: f32, a1: f32, p: (f32, f32)) -> f32 {
    let (vx, vy) = (p.0 - c.0, p.1 - c.1);
    let d = (vx * vx + vy * vy).sqrt();
    let angle = vy.atan2(vx);
    let span = (a1 - a0).rem_euclid(TAU);
    let rel = (angle - a0).rem_euclid(TAU);
    if rel <= span {
        (d - r).abs()
    } else {
        let p0 = (c.0 + r * a0.cos(), c.1 + r * a0.sin());
        let p1 = (c.0 + r * a1.cos(), c.1 + r * a1.sin());
        let d0 = (p.0 - p0.0).hypot(p.1 - p0.1);
        let d1 = (p.0 - p1.0).hypot(p.1 - p1.1);
        d0.min(d1)
    }
}

/// Signed distance to a polygon: negative inside, positive outside.
fn signed_distance_to_poly(points: &[(f32, f32)], p: (f32, f32)) -> f32 {
    let mut inside = false;
    let n = points.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = points[i];
        let (xj, yj) = points[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    let mut nearest = f32::INFINITY;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        nearest = nearest.min(distance_to_segment(a, b, p));
    }
    if inside {
        -nearest
    } else {
        nearest
    }
}

/// Coverage (0..=1) of `p` against every primitive, taking the strongest.
fn coverage(prims: &[PxPrim], p: (f32, f32), stroke_half: f32) -> f32 {
    let mut cov: f32 = 0.0;
    for prim in prims {
        let value = match prim {
            PxPrim::Stroke(points, closed) => {
                let mut d = f32::INFINITY;
                for pair in points.windows(2) {
                    d = d.min(distance_to_segment(pair[0], pair[1], p));
                }
                if *closed && points.len() > 2 {
                    d = d.min(distance_to_segment(points[points.len() - 1], points[0], p));
                }
                if points.len() == 1 {
                    d = (p.0 - points[0].0).hypot(p.1 - points[0].1);
                }
                (stroke_half + 0.5 - d).clamp(0.0, 1.0)
            }
            PxPrim::Arc(c, r, a0, a1) => {
                let d = distance_to_arc(*c, *r, *a0, *a1, p);
                (stroke_half + 0.5 - d).clamp(0.0, 1.0)
            }
            PxPrim::Ring(c, r) => {
                let d = ((p.0 - c.0).hypot(p.1 - c.1) - r).abs();
                (stroke_half + 0.5 - d).clamp(0.0, 1.0)
            }
            PxPrim::Disc(c, r) => {
                let d = (p.0 - c.0).hypot(p.1 - c.1) - r;
                (0.5 - d).clamp(0.0, 1.0)
            }
            PxPrim::Fill(points) => {
                let d = signed_distance_to_poly(points, p);
                (0.5 - d).clamp(0.0, 1.0)
            }
        };
        if value > cov {
            cov = value;
        }
    }
    cov
}

/// Rasterize `icon` into a `px` by `px` white image with coverage in the alpha.
fn rasterize(icon: Icon, px: usize) -> egui::ColorImage {
    // Draw on a canvas of at least MIN_CANVAS, then box-downsample by an
    // integer factor so the averaged edges stay clean.
    let factor = MIN_CANVAS.div_ceil(px.max(1)).max(1);
    let big = px * factor;
    let scale = big as f32 / 24.0;
    let origin = big as f32 / 2.0;
    // Glyphs are authored with a 2-unit stroke; 0.75 halves it to a 1.5-unit
    // stroke, which reads lighter (the Lucide default is 2, we want thinner).
    let stroke_half = scale * 0.75;

    let to_px = |x: f32, y: f32| (origin + (x - 12.0) * scale, origin + (y - 12.0) * scale);
    let prims: Vec<PxPrim> = primitives(icon)
        .into_iter()
        .map(|prim| match prim {
            Prim::Stroke(points, closed) => PxPrim::Stroke(
                points.into_iter().map(|(x, y)| to_px(x, y)).collect(),
                closed,
            ),
            Prim::Arc(c, r, a0, a1) => {
                let c = to_px(c.0, c.1);
                PxPrim::Arc(c, r * scale, a0, a1)
            }
            Prim::Ring(c, r) => {
                let c = to_px(c.0, c.1);
                PxPrim::Ring(c, r * scale)
            }
            Prim::Disc(c, r) => {
                let c = to_px(c.0, c.1);
                PxPrim::Disc(c, r * scale)
            }
            Prim::Fill(points) => {
                PxPrim::Fill(points.into_iter().map(|(x, y)| to_px(x, y)).collect())
            }
        })
        .collect();

    // Sample the supersampled grid, then box-downsample to the final size.
    let mut samples = vec![0.0_f32; big * big];
    for j in 0..big {
        for i in 0..big {
            let p = (i as f32 + 0.5, j as f32 + 0.5);
            samples[j * big + i] = coverage(&prims, p, stroke_half);
        }
    }

    let mut rgba = vec![0_u8; px * px * 4];
    let inv = 1.0 / (factor * factor) as f32;
    for oy in 0..px {
        for ox in 0..px {
            let mut acc = 0.0;
            for sj in 0..factor {
                for si in 0..factor {
                    acc += samples[(oy * factor + sj) * big + (ox * factor + si)];
                }
            }
            let alpha = (acc * inv).clamp(0.0, 1.0);
            let idx = (oy * px + ox) * 4;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([px, px], &rgba)
}

/// Get (or build) the cached white glyph texture for `icon` at `px` pixels.
fn texture_for(ctx: &egui::Context, icon: Icon, px: usize) -> egui::TextureHandle {
    static CACHE: OnceLock<Mutex<HashMap<(u8, usize), egui::TextureHandle>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().expect("icon texture cache");
    map.entry((icon as u8, px))
        .or_insert_with(|| {
            let image = rasterize(icon, px);
            ctx.load_texture(
                format!("icon/{}/{}", icon.name(), px),
                image,
                egui::TextureOptions::LINEAR,
            )
        })
        .clone()
}

/// Paint an icon centred at `center`, sized to a `size` x `size` box.
pub fn paint(painter: &Painter, center: Pos2, size: f32, color: Color32, icon: Icon) {
    let px = size.round().clamp(8.0, 512.0) as usize;
    let texture = texture_for(painter.ctx(), icon, px);
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
    painter.image(texture.id(), rect, uv, color);
}

/// Allocate a square and paint an icon into it, always at [`GLYPH`] size.
pub fn icon(ui: &mut egui::Ui, icon: Icon, _size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(GLYPH), egui::Sense::hover());
    paint(ui.painter(), rect.center(), GLYPH, color, icon);
}

/// A clickable icon with a hover background, always at [`GLYPH`] size.
///
/// Focusable by keyboard (Tab) and announced to screen readers with the icon's
/// [`Icon::accessible_label`]; a focused control draws a visible accent ring.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            icon.accessible_label(),
        )
    });
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(6),
            ui.visuals().widgets.hovered.bg_fill,
        );
    }
    if response.has_focus() {
        // Visible keyboard-focus affordance.
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(6),
            egui::Stroke::new(1.5_f32, crate::theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    paint(ui.painter(), rect.center(), GLYPH, color, icon);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::{rasterize, Icon};

    #[test]
    fn icon_enum_is_copy() {
        let a = Icon::Chat;
        let b = a;
        assert_eq!(a, b);
    }

    #[test]
    fn rasterizes_every_icon_with_content() {
        for icon in Icon::ALL {
            let image = rasterize(icon, 24);
            assert_eq!(image.size, [24, 24]);
            let lit = image.pixels.iter().filter(|p| p.a() > 8).count();
            assert!(lit > 8, "{} rendered (almost) empty", icon.name());
        }
    }

    #[test]
    fn every_icon_has_a_screen_reader_label() {
        for icon in Icon::ALL {
            assert!(!icon.name().is_empty(), "missing id name");
            let label = icon.accessible_label();
            assert!(
                !label.trim().is_empty(),
                "{} has no a11y label",
                icon.name()
            );
            // Labels should read like words, not kebab-case ids.
            assert!(
                !label.contains('-'),
                "{} label is an id: {label}",
                icon.name()
            );
        }
    }

    #[test]
    fn file_icons_follow_the_extension() {
        assert_eq!(Icon::for_file("package.json"), Icon::FileJson);
        assert_eq!(Icon::for_file("ci.yml"), Icon::FileYaml);
        assert_eq!(Icon::for_file("main.py"), Icon::FilePython);
        assert_eq!(Icon::for_file("index.html"), Icon::FileHtml);
        assert_eq!(Icon::for_file("theme.scss"), Icon::FileCss);
        assert_eq!(Icon::for_file("app.jsx"), Icon::FileJs);
        assert_eq!(Icon::for_file("app.ts"), Icon::FileTs);
        assert_eq!(Icon::for_file("lib.rs"), Icon::FileRust);
        assert_eq!(Icon::for_file("README.md"), Icon::FileMarkdown);
        assert_eq!(Icon::for_file("run.ps1"), Icon::FileShell);
        assert_eq!(Icon::for_file("Cargo.toml"), Icon::FileConfig);
        assert_eq!(Icon::for_file("main.cpp"), Icon::FileCLike);
        assert_eq!(Icon::for_file("schema.sql"), Icon::FileSql);
        assert_eq!(Icon::for_file("config.xml"), Icon::FileXml);
        assert_eq!(Icon::for_file("Cargo.lock"), Icon::FileLock);
        assert_eq!(Icon::for_file("build.log"), Icon::FileLog);
        assert_eq!(Icon::for_file("notes.txt"), Icon::FileText);
        assert_eq!(Icon::for_file("data.csv"), Icon::FileCsv);
        assert_eq!(Icon::for_file("main.go"), Icon::FileGo);
        assert_eq!(Icon::for_file("app.rb"), Icon::FileRuby);
        assert_eq!(Icon::for_file("logo.svg"), Icon::Image);
        assert_eq!(Icon::for_file("Main.java"), Icon::FileJava);
        assert_eq!(Icon::for_file("build.gradle.kts"), Icon::FileKotlin);
        assert_eq!(Icon::for_file("Program.cs"), Icon::FileCSharp);
        assert_eq!(Icon::for_file("index.php"), Icon::FilePhp);
        assert_eq!(Icon::for_file("ContentView.swift"), Icon::FileSwift);
        assert_eq!(Icon::for_file("init.lua"), Icon::FileLua);
        assert_eq!(Icon::for_file("script.pl"), Icon::FilePerl);
        assert_eq!(Icon::for_file("analysis.R"), Icon::FileR);
        assert_eq!(Icon::for_file("Main.scala"), Icon::FileScala);
        assert_eq!(Icon::for_file("main.dart"), Icon::FileDart);
        assert_eq!(Icon::for_file("app.ex"), Icon::FileElixir);
        assert_eq!(Icon::for_file("server.erl"), Icon::FileErlang);
        assert_eq!(Icon::for_file("Main.hs"), Icon::FileHaskell);
        assert_eq!(Icon::for_file("core.clj"), Icon::FileClojure);
        assert_eq!(Icon::for_file("Lib.fs"), Icon::FileFSharp);
        assert_eq!(Icon::for_file("main.zig"), Icon::FileZig);
        assert_eq!(Icon::for_file("boot.asm"), Icon::FileAssembly);
        assert_eq!(Icon::for_file("solve.jl"), Icon::FileJulia);
        assert_eq!(Icon::for_file("Token.sol"), Icon::FileSolidity);
        assert_eq!(Icon::for_file("schema.graphql"), Icon::FileGraphql);
        assert_eq!(Icon::for_file("service.proto"), Icon::FileProto);
        assert_eq!(Icon::for_file("main.tf"), Icon::FileTerraform);
        assert_eq!(Icon::for_file("flake.nix"), Icon::FileNix);
        assert_eq!(Icon::for_file("build.gradle"), Icon::FileGroovy);
        assert_eq!(Icon::for_file("App.vue"), Icon::FileVue);
        assert_eq!(Icon::for_file("App.svelte"), Icon::FileSvelte);
        assert_eq!(Icon::for_file("index.astro"), Icon::FileAstro);
        assert_eq!(Icon::for_file("analysis.ipynb"), Icon::FileNotebook);
        assert_eq!(Icon::for_file("Dockerfile"), Icon::FileDocker);
        assert_eq!(Icon::for_file("Makefile"), Icon::FileMake);
        assert_eq!(Icon::for_file(".gitignore"), Icon::FileGit);
        assert_eq!(Icon::for_file(".env.local"), Icon::FileEnv);
        assert_eq!(Icon::for_file("app.db"), Icon::FileDatabase);
        assert_eq!(Icon::for_file("bundle.tar.gz"), Icon::FileArchive);
        assert_eq!(Icon::for_file("report.pdf"), Icon::FilePdf);
        assert_eq!(Icon::for_file("track.mp3"), Icon::FileAudio);
        assert_eq!(Icon::for_file("clip.mp4"), Icon::FileVideo);
        assert_eq!(Icon::for_file("Inter.ttf"), Icon::FileFont);
        assert_eq!(Icon::for_file("change.patch"), Icon::FileDiff);
        assert_eq!(Icon::for_file("paper.tex"), Icon::FileTex);
        assert_eq!(Icon::for_file("server.pem"), Icon::FileKey);
        assert_eq!(Icon::for_file("tool.exe"), Icon::FileBinary);
        assert_eq!(Icon::for_file("LICENSE"), Icon::FileText);
        assert_eq!(Icon::for_file("package-lock.json"), Icon::FileLock);
        assert_eq!(Icon::for_file("go.mod"), Icon::FileGo);
        // Unknown (or extensionless) files keep the plain page.
        assert_eq!(Icon::for_file("mystery.zzz"), Icon::File);
        assert_eq!(Icon::for_file("README"), Icon::FileMarkdown);
    }
}
