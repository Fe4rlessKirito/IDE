//! GUI application root.
//!
//! `mod.rs` owns the shared state types (`RushApp` and its enums/structs)
//! and the cross-module glob imports; implementation lives in the sibling
//! modules (boot, projects, sessions, files, agent, lsp, git, review, home,
//! chat, composer, panels, extras, settings, setup, modals, integrations,
//! palette, demo, update) and their helper modules (format, keys, text,
//! images, fs, terminal_style, transcript, widgets). Child modules can use
//! private parent items via `use super::*`; moved methods are `pub(super)`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use image::ImageEncoder as _;

use ide_agent::{
    approval_channel, AgentEvent, ApprovalRequest, ChangeLedger, PermissionMode, TaskStatus,
    TodoItem, TokenUsage, Tool,
};
use ide_app::Core;
use ide_core::config::{
    normalize_model, AccountConfig, Config, LspServerConfig, McpServerConfig, McpTransportKind,
    ModelMeta, ProviderConfig, ProviderKind, RotationStrategy, UiPrefs,
};
use ide_core::diff::{apply, diff_hunks, render_hunk, render_hunk_side_by_side, DiffLine, Hunk};
use ide_core::ids::{ProjectId, SessionId};
use ide_core::message::{ContentBlock, Message, MessageMeta, Role};

use crate::icons;
use crate::lsp::{language_id, path_key, LspManager, LspUpdate};
use crate::markdown;
use crate::onboarding::OnboardingArt;
use crate::theme;

use ide_terminal::Terminal;

mod agent;
mod boot;
mod browser;
mod chat;
mod composer;
mod demo;
mod extras;
mod files;
mod format;
mod fs;
mod git;
mod home;
mod images;
mod integrations;
mod keys;
mod lsp;
mod modals;
mod palette;
mod panels;
mod projects;
mod review;
mod sessions;
mod settings;
mod setup;
mod terminal_style;
mod text;
mod toast;
mod transcript;
mod update;
mod widgets;
use self::{
    browser::*, demo::*, format::*, fs::*, images::*, keys::*, terminal_style::*, text::*,
    transcript::*, widgets::*,
};
#[cfg(test)]
mod tests;

/// Messages from the agent worker thread back to the UI thread.
enum UiMsg {
    Event(AgentEvent),
    /// A tool in the daemon turn is waiting for approval.
    Approval(ide_server::turns::ApprovalView),
    Done(Result<Vec<Message>, String>),
}

struct McpResult {
    direct: Vec<Arc<dyn Tool>>,
    discovery: Option<Arc<ide_agent::McpDiscovery>>,
    errors: Vec<(String, String)>,
}

/// A finished background load for a Home project selection.
struct ProjectLoad {
    project: ProjectId,
    sessions: Vec<ide_core::Session>,
}

/// A finished background `git status` refresh.
struct GitSnapshot {
    root: PathBuf,
    git: Option<ide_vcs::GitStatus>,
    remote: Option<String>,
}

/// A tool awaiting the user's approval, from the in-process agent or the daemon.
struct PendingApproval {
    tool: String,
    path: Option<String>,
    preview: String,
    responder: ApprovalSink,
}

/// Where an approval decision goes: straight back to the in-process gate, or to
/// the daemon turn's thread (which forwards it as `agent_approve`).
enum ApprovalSink {
    Local(std::sync::mpsc::SyncSender<bool>),
    Daemon(Sender<bool>),
}

impl ApprovalSink {
    fn send(&self, decision: bool) {
        match self {
            ApprovalSink::Local(tx) => {
                let _ = tx.send(decision);
            }
            ApprovalSink::Daemon(tx) => {
                let _ = tx.send(decision);
            }
        }
    }
}

#[derive(Clone)]
struct OpenFile {
    path: PathBuf,
    /// Rope-backed text buffer (the editing core).
    buffer: ide_editor::TextBuffer,
    dirty: bool,
}

/// One piece of context attached to the next chat message.
struct Attachment {
    label: String,
    text: String,
    image: Option<ImageAttachment>,
    /// Source file on disk, when attached from a path; clicking the chip opens
    /// a read-only preview of it.
    path: Option<PathBuf>,
}

#[derive(Clone)]
struct ImageAttachment {
    label: String,
    media_type: String,
    /// Base64 of the original image bytes (sent to the provider).
    data: String,
    width: usize,
    height: usize,
    /// Decoded RGBA (thumbnail + clipboard copy).
    rgba: Vec<u8>,
    texture: Option<egui::TextureHandle>,
}

impl ImageAttachment {
    /// Decode a provider-ready base64 image for display. A width of 0 marks an
    /// image that could not be decoded (the block is skipped in the transcript).
    fn from_base64(media_type: &str, data: &str) -> Self {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()
            .and_then(|bytes| decode_image_rgba(&bytes));
        let (width, height, rgba) = decoded.unwrap_or((0, 0, Vec::new()));
        Self {
            label: "Image".to_string(),
            media_type: media_type.to_string(),
            data: data.to_string(),
            width,
            height,
            rgba,
            texture: None,
        }
    }

    fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if self.texture.is_none() {
            let color =
                egui::ColorImage::from_rgba_unmultiplied([self.width, self.height], &self.rgba);
            self.texture = Some(ctx.load_texture(
                format!(
                    "attachment-{}-{}x{}",
                    self.media_type, self.width, self.height
                ),
                color,
                egui::TextureOptions::LINEAR,
            ));
        }
        self.texture.as_ref()
    }
}

/// An `@` mention being typed in the composer, e.g. the `@src/theme.rs` in
/// "look at @src/theme.rs". Indices are character (not byte) positions.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mention {
    /// Char index of the `@`.
    start: usize,
    /// Char index just after the query (the caret).
    end: usize,
    /// Text typed after `@` (may be empty).
    query: String,
}

/// One candidate row in the mention popup.
#[derive(Clone, Debug)]
struct MentionItem {
    /// What gets inserted, e.g. `@src/theme.rs` or `@src/theme.rs#apply`.
    insert: String,
    icon: icons::Icon,
    /// The row's main label.
    label: String,
    /// A muted right-aligned detail (symbol kind / path).
    detail: String,
}

/// How long a toast lingers before it dismisses itself.
const TOAST_LIFETIME: f32 = 9.0;

/// Above this many chars the editor drops rich highlighting and the minimap,
/// both of which are O(n) over the whole buffer every frame.
const LARGE_FILE_CHARS: usize = 2_000_000;

/// The narrowest the agent chat panel may become. The composer's fixed controls
/// (`+` 24 + image 24 + effort label ~68 + send 28 + spacings ~20 + the tray and
/// card margins ~36) come to roughly 220px before any model label, so 320 keeps
/// the model name legible and stops the row from spilling out of its tray.
const CHAT_PANEL_MIN_WIDTH: f32 = 320.0;

/// Cap on one file attached to a chat message.
const MAX_ATTACH_CHARS: usize = 24_000;

/// Cap on the read-only text preview (keeps one huge file from stalling the
/// right panel's layout every frame).
const READER_MAX_CHARS: usize = 200_000;

/// Attachment preview tile size in the composer (square).
const ATTACHMENT_PREVIEW: f32 = 256.0;

/// One file under review after a turn: its base, its hunks, and which hunks the
/// user has accepted so far.
struct ReviewFile {
    path: PathBuf,
    display: String,
    /// Contents before the turn (`None` = the file was created).
    before: Option<String>,
    hunks: Vec<Hunk>,
    accepted: Vec<bool>,
    /// The file's content when the review captured it (what we last wrote or
    /// saw on disk). Used to detect external edits before overwriting.
    captured: String,
}

impl ReviewFile {
    fn base(&self) -> &str {
        self.before.as_deref().unwrap_or("")
    }

    /// Current on-disk content given the accepted set.
    fn current(&self) -> String {
        apply(self.base(), &self.hunks, &self.accepted)
    }

    fn added(&self) -> usize {
        self.hunks
            .iter()
            .zip(&self.accepted)
            .filter(|(_, keep)| **keep)
            .map(|(hunk, _)| hunk.added())
            .sum()
    }

    fn removed(&self) -> usize {
        self.hunks
            .iter()
            .zip(&self.accepted)
            .filter(|(_, keep)| **keep)
            .map(|(hunk, _)| hunk.removed())
            .sum()
    }

    fn all_accepted(&self) -> bool {
        self.accepted.iter().all(|keep| *keep)
    }
}

/// How much autonomy the agent has this turn (the "autonomy modes" pattern).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentMode {
    Plan,
    Ask,
    Auto,
}

impl AgentMode {
    fn next(self) -> Self {
        match self {
            AgentMode::Plan => AgentMode::Ask,
            AgentMode::Ask => AgentMode::Auto,
            AgentMode::Auto => AgentMode::Plan,
        }
    }

    /// Wire name used by the preferences (`plan` / `ask` / `auto`).
    fn from_key(key: &str) -> Self {
        match key {
            "plan" => AgentMode::Plan,
            "auto" => AgentMode::Auto,
            _ => AgentMode::Ask,
        }
    }
}

/// The sections in the full-window Settings surface.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    General,
    Appearance,
    Controls,
    Extensions,
    Languages,
    Skills,
    About,
}

impl SettingsSection {
    const ALL: [SettingsSection; 7] = [
        SettingsSection::General,
        SettingsSection::Appearance,
        SettingsSection::Controls,
        SettingsSection::Extensions,
        SettingsSection::Languages,
        SettingsSection::Skills,
        SettingsSection::About,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsSection::General => "General",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Controls => "Controls",
            SettingsSection::Extensions => "Extensions",
            SettingsSection::Languages => "Languages",
            SettingsSection::Skills => "Skills",
            SettingsSection::About => "About",
        }
    }
}

/// Searchable settings entries: label, keywords, and the section they live in.
const SETTINGS_INDEX: &[(&str, &str, SettingsSection)] = &[
    (
        "Reopen the last project on launch",
        "startup startup open project",
        SettingsSection::General,
    ),
    (
        "Use my GitHub login",
        "github gh git credentials permission diff browser",
        SettingsSection::General,
    ),
    (
        "Agent memory",
        "memory notes vault preferences remember forget",
        SettingsSection::General,
    ),
    (
        "Default autonomy mode",
        "plan ask auto permissions approval mode",
        SettingsSection::General,
    ),
    (
        "Input budget",
        "context tokens budget compaction",
        SettingsSection::General,
    ),
    (
        "Side panel on startup",
        "panel layout tools",
        SettingsSection::Appearance,
    ),
    (
        "Reduce motion",
        "animation slide panel motion",
        SettingsSection::Appearance,
    ),
    (
        "Theme",
        "theme colors appearance dark",
        SettingsSection::Appearance,
    ),
    (
        "High contrast",
        "accessibility contrast theme a11y",
        SettingsSection::Appearance,
    ),
    (
        "Text size",
        "accessibility zoom scale font text size a11y",
        SettingsSection::Appearance,
    ),
    (
        "Keybindings",
        "shortcuts keys rebind keyboard controls",
        SettingsSection::Controls,
    ),
    (
        "Providers & API keys",
        "provider api key integrations account model",
        SettingsSection::Extensions,
    ),
    (
        "MCP servers",
        "mcp tools server extensions",
        SettingsSection::Extensions,
    ),
    (
        "Language servers",
        "lsp language server rust typescript python go",
        SettingsSection::Languages,
    ),
    ("Skills", "skills", SettingsSection::Skills),
    ("About", "version about build", SettingsSection::About),
];

/// Response-length budget, surfaced as the composer's effort selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    fn label(self) -> &'static str {
        match self {
            Effort::Low => "Low",
            Effort::Medium => "Medium",
            Effort::High => "High",
        }
    }

    fn max_tokens(self) -> u32 {
        match self {
            Effort::Low => 1024,
            Effort::Medium => 4096,
            Effort::High => 16000,
        }
    }
}

/// Which tab strip a drag is reordering (chat tabs, editor file tabs, or the
/// extras tool tabs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabStrip {
    Chat,
    File,
    Tool,
}

/// Move `items[from]` to `to`, keeping `active` pointing at the same item.
fn reorder_tabs<T>(items: &mut Vec<T>, from: usize, to: usize, active: &mut Option<usize>) {
    let len = items.len();
    if from >= len || to >= len || from == to {
        return;
    }
    let item = items.remove(from);
    items.insert(to, item);
    if let Some(index) = active {
        *index = if *index == from {
            to
        } else if from < *index && *index <= to {
            *index - 1
        } else if to <= *index && *index < from {
            *index + 1
        } else {
            *index
        };
    }
}

/// Problems reported for one file by a language server.
#[derive(Clone)]
struct FileDiagnostics {
    path: PathBuf,
    items: Vec<ide_lsp::Diagnostic>,
}

/// One line that matched a find-in-files query.
#[derive(Clone)]
struct SearchHit {
    path: PathBuf,
    line: usize,
    preview: String,
}

/// The tools-side state that belongs to one chat: which tool tab is showing,
/// the open files/editor, and the last search. Each conversation keeps its own
/// so switching chats swaps the whole right-hand panel.
#[derive(Clone)]
struct ChatWorkspace {
    show_extras: bool,
    extra_tabs: Vec<ToolTab>,
    active_extra: Option<usize>,
    files: Vec<OpenFile>,
    active_file: Option<usize>,
    cursor: (usize, usize),
    pending_goto_line: Option<usize>,
    /// Folders expanded in the file explorer tree.
    expanded_dirs: HashSet<PathBuf>,
    search_query: String,
    search_case: bool,
    search_results: Vec<SearchHit>,
    terminal_scroll: usize,
    /// The agent's task plan for this chat (from `todo_write`).
    plan: Vec<TodoItem>,
    /// Estimated cost (USD) accumulated for this conversation.
    session_cost: f64,
    /// Input tokens of this conversation's most recent request (context ring).
    context_used: u64,
}

impl ChatWorkspace {
    /// A brand-new chat starts with one blank "New tab".
    fn fresh() -> Self {
        Self {
            show_extras: true,
            extra_tabs: vec![ToolTab::new(SidebarTab::New)],
            active_extra: Some(0),
            files: Vec::new(),
            active_file: None,
            cursor: (1, 1),
            pending_goto_line: None,
            expanded_dirs: HashSet::new(),
            search_query: String::new(),
            search_case: false,
            search_results: Vec::new(),
            terminal_scroll: 0,
            plan: Vec::new(),
            session_cost: 0.0,
            context_used: 0,
        }
    }
}

/// A live tool-call row shown while a turn is running.
struct Activity {
    id: String,
    verb: String,
    target: String,
    done: Option<bool>,
}

/// A transient message surfaced in the bottom-left corner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Error,
    Success,
}

struct Toast {
    message: String,
    born: std::time::Instant,
    /// Sticky toasts stay put until dismissed (used by the demo shot).
    sticky: bool,
    kind: ToastKind,
}

/// What the user chose on the empty chat screen.
enum EmptyChoice {
    /// A starter prompt to drop into the composer.
    Starter(String),
    /// Open the Integrations connect view (no provider key yet).
    Connect,
}

/// One row in the command palette: a command or a file to open.
enum PaletteEntry {
    Command(&'static str),
    File { path: PathBuf, label: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IntegrationSection {
    Popular,
    Service,
}

/// A provider the user can connect from the Integrations manager.
struct Integration {
    id: &'static str,
    name: &'static str,
    kind: ProviderKind,
    base_url: &'static str,
    default_model: &'static str,
    section: IntegrationSection,
}

/// What the wizard's right panel asked for after a frame.
#[derive(Default)]
struct SetupNav {
    back: bool,
    next: bool,
    done: bool,
    skip: bool,
}

/// A kind of tool a side-panel tab can show. The agent chat is the main
/// surface; these are the tools the user (and the agent) drive alongside it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    /// A blank tab: its content is the options page.
    New,
    Review,
    Files,
    Search,
    Git,
    Terminal,
    Browser,
    Tools,
    Diagnostics,
    Outline,
    Memory,
    /// A read-only text file preview opened from an agent-chat file link.
    Reader,
    /// The changed lines of one edit tool call, opened from its summary row.
    EditDiff,
}

impl SidebarTab {
    /// The default tab title.
    fn title(self) -> &'static str {
        match self {
            SidebarTab::New => "New tab",
            SidebarTab::Review => "Diff",
            SidebarTab::Files => "Explorer",
            SidebarTab::Search => "Search",
            SidebarTab::Git => "Git",
            SidebarTab::Tools => "Tools",
            SidebarTab::Terminal => "Terminal",
            SidebarTab::Browser => "Browser",
            SidebarTab::Diagnostics => "Problems",
            SidebarTab::Outline => "Outline",
            SidebarTab::Memory => "Memory",
            SidebarTab::Reader => "Preview",
            SidebarTab::EditDiff => "Diff",
        }
    }

    fn icon(self) -> icons::Icon {
        match self {
            SidebarTab::New => icons::Icon::Grid,
            SidebarTab::Review => icons::Icon::List,
            SidebarTab::Files => icons::Icon::Folder,
            SidebarTab::Search => icons::Icon::Search,
            SidebarTab::Git => icons::Icon::Branch,
            SidebarTab::Tools => icons::Icon::Sliders,
            SidebarTab::Terminal => icons::Icon::Terminal,
            SidebarTab::Browser => icons::Icon::Globe,
            SidebarTab::Diagnostics => icons::Icon::Alert,
            SidebarTab::Outline => icons::Icon::List,
            SidebarTab::Memory => icons::Icon::Branch,
            SidebarTab::Reader => icons::Icon::FileText,
            SidebarTab::EditDiff => icons::Icon::List,
        }
    }
}

/// One open tab in the right tools panel: a kind (which picks the content and
/// the icon) plus a title, closed with the ✕ on the tab itself. Reader and
/// edit-diff tabs also carry the file they show.
#[derive(Clone)]
struct ToolTab {
    kind: SidebarTab,
    title: String,
    path: Option<PathBuf>,
    /// `(before, after)` for a per-edit diff tab.
    diff: Option<(String, String)>,
}

impl ToolTab {
    fn new(kind: SidebarTab) -> Self {
        Self {
            kind,
            title: kind.title().to_string(),
            path: None,
            diff: None,
        }
    }

    /// A read-only preview of one text file.
    fn reader(path: PathBuf) -> Self {
        let title = file_label(&path);
        Self {
            kind: SidebarTab::Reader,
            title,
            path: Some(path),
            diff: None,
        }
    }

    /// The changed lines of one edit tool call.
    fn edit_diff(path: PathBuf, before: String, after: String) -> Self {
        let title = format!("Diff · {}", file_label(&path));
        Self {
            kind: SidebarTab::EditDiff,
            title,
            path: Some(path),
            diff: Some((before, after)),
        }
    }

    /// The tab's glyph follows the file it shows, so previews read like files.
    fn icon(&self) -> icons::Icon {
        match &self.path {
            Some(path) => icons::Icon::for_file(&file_label(path)),
            None => self.kind.icon(),
        }
    }
}

/// A file's display name, for tab titles.
fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// What the native folder picker is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderPick {
    NewProject,
    OpenProject,
}

pub struct RushApp {
    core: Core,

    provider_id: String,
    model: String,

    project_path: String,
    active_project: Option<ProjectId>,
    session_id: Option<SessionId>,
    /// Chats shown as tabs in the top bar, in tab order. Closing a tab removes
    /// it here (the session itself stays on disk and is still on Home).
    open_chats: Vec<SessionId>,

    files: Vec<OpenFile>,
    active_file: Option<usize>,
    /// Cursor position in the active file, 1-based `(line, column)`.
    cursor: (usize, usize),
    /// Jump target after opening a search hit (1-based line).
    pending_goto_line: Option<usize>,
    /// Folders expanded in the file explorer tree.
    expanded_dirs: HashSet<PathBuf>,

    /// Language server manager for the active project.
    lsp: Option<LspManager>,
    /// Project root the current manager was started for.
    lsp_roots: Vec<PathBuf>,
    /// Diagnostics per file, keyed by a normalized path.
    diagnostics: HashMap<String, FileDiagnostics>,
    /// Human-readable LSP status (server ready / failed).
    lsp_status: Option<String>,
    /// A `$/progress` text from the server (e.g. "Indexing 42%"), shown in the
    /// editor header while the server works.
    lsp_progress: Option<String>,
    /// When the active buffer last changed, for debounced sync.
    lsp_dirty_at: Option<Instant>,
    /// Files already sent to the server with `didOpen`.
    lsp_opened: HashSet<String>,
    /// The text last sent to the server per file, for computing `didChange`
    /// deltas (incremental sync).
    lsp_synced: HashMap<String, String>,
    /// Monotonic id for LSP requests.
    lsp_request_id: u64,
    hover_request: Option<u64>,
    definition_request: Option<u64>,
    type_definition_request: Option<u64>,
    implementation_request: Option<u64>,
    references_request: Option<u64>,
    /// Reference locations shown in the floating list.
    references: Vec<ide_lsp::Location>,
    references_open: bool,
    workspace_symbols_request: Option<u64>,
    workspace_symbols: Vec<ide_lsp::Symbol>,
    workspace_symbols_open: bool,
    workspace_query: String,
    code_actions_request: Option<u64>,
    code_actions: Vec<ide_lsp::CodeAction>,
    code_actions_open: bool,
    completion_request: Option<u64>,
    /// An in-flight `completionItem/resolve`: `(request id, item index)`.
    completion_resolve: Option<(u64, usize)>,
    /// The completion row the pointer is over, to trigger a resolve on change.
    completion_hovered: Option<usize>,
    hover_text: Option<String>,
    completion_items: Vec<ide_lsp::CompletionItem>,
    /// Screen rect of the editor body, for positioning the completion popup.
    editor_rect: Option<egui::Rect>,
    /// The editor widget's egui id, skipped when painting the focus ring.
    editor_focus_id: Option<egui::Id>,
    /// Per-file custom-editor cursor state.
    editor_states: HashMap<String, crate::editor::EditorState>,

    /// Exact caret (char index) to restore after inserting a completion.
    pending_caret: Option<usize>,
    signature_help: Vec<String>,
    signature_request: Option<u64>,
    symbols: Vec<ide_lsp::Symbol>,
    symbols_request: Option<u64>,
    symbols_path: Option<PathBuf>,
    format_request: Option<u64>,
    rename_request: Option<u64>,
    rename_open: bool,
    rename_input: String,

    search_query: String,
    search_case: bool,
    search_results: Vec<SearchHit>,

    /// Background Home project load: session metadata is read off the UI thread
    /// (opening the SQLite store on click froze the whole app on big stores).
    project_load_rx: Option<std::sync::mpsc::Receiver<ProjectLoad>>,
    project_loading: Option<ProjectId>,
    /// Background `git status` / remote refresh (spawns `git`; never on the UI
    /// thread).
    git_refresh_rx: Option<std::sync::mpsc::Receiver<GitSnapshot>>,

    /// The open tabs in the right "extras" panel and which one is active.
    extra_tabs: Vec<ToolTab>,
    active_extra: Option<usize>,
    /// The tab currently being dragged to reorder it: the strip and its index.
    tab_drag: Option<(TabStrip, usize)>,
    /// Measured height of the composer tray, used as bottom padding in the
    /// transcript so the last message can scroll clear of the floating tray.
    composer_tray_height: f32,

    /// Home dashboard (projects + sessions) vs. the editor/composer surface.
    show_home: bool,
    /// Whether the agent-chat panel is shown on the left while a file is open.
    /// The editor owns the centre; this panel is the third column.
    show_chat_panel: bool,
    /// Measured width of the left chat panel.
    chat_panel_width: f32,
    home_query: String,
    /// Extra Home session rows revealed by "Show more" (keeps the per-frame
    /// row count bounded with very large histories).
    home_extra: usize,
    show_help: bool,
    /// The context-budget viewer (palette → "Context budget").
    show_context: bool,
    /// First-run "Agent setup" panel (indexing, tools, memory folding).
    show_agent_setup: bool,
    /// Current page of the agent setup wizard (0..=2).
    agent_setup_step: usize,
    /// Whether the Tools step's inline permission list is expanded.
    setup_tools_open: bool,
    /// Lazily loaded illustrations for the setup wizard.
    onboarding_art: OnboardingArt,
    /// A dev view that lays every icon out at several sizes (`RUSH_DEMO_ICONS`).
    show_icons: bool,
    /// Expanded model picker state.
    model_menu_open: bool,
    model_query: String,
    model_button_rect: Option<egui::Rect>,
    /// Expanded reasoning/effort picker state.
    effort_menu_open: bool,
    effort_button_rect: Option<egui::Rect>,
    recent_models: Vec<(String, String)>,

    chat: Vec<Message>,
    input: String,
    /// Id of the composer's text field (its global focus ring is suppressed).
    composer_input_id: Option<egui::Id>,
    /// The `@` mention being typed in the composer, if any.
    mention: Option<Mention>,
    /// Highlighted row in the mention popup.
    mention_index: usize,
    /// The composer input's rect, so the mention popup can anchor above it.
    mention_input_rect: Option<egui::Rect>,
    /// Project symbol index powering `@symbol` mentions (built lazily).
    mention_symbols: Option<ide_agent::symbols::SymbolIndex>,
    mention_project: Option<PathBuf>,
    streaming: String,
    reasoning: String,
    activity: Vec<Activity>,
    turn_started: Option<Instant>,
    /// Token usage accumulated across the steps of the current turn.
    turn_usage: TokenUsage,
    /// Token usage from the last finished turn, shown in the agent header.
    last_usage: Option<TokenUsage>,
    /// Input tokens of the **most recent** request — the size of the context the
    /// model is holding; drives the header's context ring.
    context_used: u64,
    /// Accumulated estimated cost (USD) for this conversation, shown in the
    /// header next to the context ring.
    session_cost: f64,
    /// Composition of the most recent request (system / conversation / tools),
    /// shown in the context-budget panel.
    last_estimate: Option<ide_agent::RequestEstimate>,
    mode: AgentMode,
    effort: Effort,
    cancel: Arc<AtomicBool>,
    queued: Vec<Message>,
    busy: bool,
    /// Set while the provider is rotating / failing over inside a turn.
    retrying: Option<String>,
    /// True after a turn ends in error, so the composer offers a retry chip.
    retry_available: bool,
    /// The last turn's error text, shown with the retry chip.
    last_turn_error: Option<String>,
    rx: Option<Receiver<UiMsg>>,
    mcp_rx: Option<Receiver<McpResult>>,
    approval_rx: Option<Receiver<ApprovalRequest>>,
    pending_approval: Option<PendingApproval>,
    /// Sends an approval decision to a daemon turn (its thread forwards it to
    /// `agent_approve`).
    daemon_approval_tx: Option<Sender<bool>>,

    /// A file awaiting an unsaved-changes decision before it is closed.
    pending_close: Option<usize>,
    /// Whether the quit-confirmation dialog is showing.
    pending_quit: bool,
    /// Set once the user confirms discarding on quit, so the close proceeds.
    allow_quit: bool,

    /// In-file find/replace state.
    find_open: bool,
    find_replace_open: bool,
    find_query: String,
    find_last_query: String,
    find_replace: String,
    /// Matches for the active file as char ranges (start, end).
    find_matches: Vec<(usize, usize)>,
    find_index: usize,
    find_request_focus: bool,
    /// A selection to apply to the custom editor on the next frame.
    pending_selection: Option<(usize, usize)>,

    /// Files attached to the next chat message as context.
    attachments: Vec<Attachment>,
    /// Image shown in the full-screen preview (composer chip or transcript).
    preview: Option<ImageAttachment>,
    /// Zoom factor and pan offset for the full-screen image preview.
    preview_zoom: f32,
    preview_pan: egui::Vec2,
    /// Decoded transcript images, keyed by a hash of their bytes.
    transcript_images: HashMap<u64, ImageAttachment>,

    /// When each dirty file was last mirrored to the crash-safe backup dir.
    last_backup: HashMap<PathBuf, Instant>,
    /// Backups found at startup whose files had unsaved changes.
    pending_restore: Vec<crate::backup::Backup>,

    /// The bottom-left error pill, if one is showing.
    toast: Option<Toast>,
    show_settings: bool,
    logs_open: bool,
    settings_section: SettingsSection,
    settings_query: String,
    /// Per-project overrides from `<root>/.rush/settings.json`.
    project_settings: ide_core::config::ProjectSettings,
    settings_provider: String,

    /// Integrations manager (connect providers) modal.
    show_integrations: bool,
    integrations_query: String,
    /// Integration id currently selected in the manager's detail pane.
    connect_provider: Option<String>,
    connect_key: String,
    /// Manage-models modal (show/hide models in the selector).
    show_model_manager: bool,
    manage_query: String,
    manage_collapsed: HashSet<String>,

    git: Option<ide_vcs::GitStatus>,
    git_selected: Option<String>,
    git_diff: Option<(String, String)>,
    git_message: String,
    /// The `origin` URL, refreshed with git status.
    git_remote: Option<String>,
    /// GitHub login reported by `gh api user` (only with consent).
    github_login: Option<String>,
    github_check_rx: Option<Receiver<Option<String>>>,
    github_checked: bool,

    /// Pre-edit contents collected by the agent for this turn.
    change_ledger: ChangeLedger,
    /// Reviewable changes from the last turn (empty once reviewed/kept).
    review: Vec<ReviewFile>,
    show_review: bool,
    /// Ledger length last turned into review rows (avoids re-reading files).
    review_ledger_seen: usize,
    /// Render review hunks side by side instead of unified.
    review_side_by_side: bool,

    terminal: Option<Terminal>,
    /// Request keyboard focus for the terminal on the next frame (when opened).
    terminal_focus: bool,
    /// The terminal's focusable id, so the global accent ring can skip it.
    terminal_input_id: Option<egui::Id>,
    /// The Browser tab's current URL.
    browser_url: String,
    /// Whether the tab should show the embedded page (vs the start page).
    browser_started: bool,
    /// The native WebView2 child, created lazily on the first navigation.
    browser: Option<BrowserView>,
    /// A reparented Brave window (preferred over WebView2 when installed).
    brave: Option<BraveView>,
    /// Background Brave-window detection result.
    brave_rx: Option<Receiver<Option<BraveView>>>,
    /// Navigation events from wry's thread.
    browser_nav_rx: Option<Receiver<BrowserNav>>,
    /// The eframe parent HWND (Windows only), for the child webview.
    window_hwnd: Option<isize>,
    /// Whether the right-hand "extras" panel (tools) is expanded.
    show_extras: bool,
    terminal_scroll: usize,
    /// The agent's task plan for the active chat (from `todo_write`).
    plan: Vec<TodoItem>,
    /// Whether the plan popup above the composer is expanded.
    plan_open: bool,
    /// The Memory tools tab (project + app vault, list or graph).
    memory_view: crate::memory_view::MemoryPanel,
    /// Where the memory tab reads from when `RUSH_DEMO_MEMORY` seeds sample
    /// notes (kept out of the repo so demos never dirty the working tree).
    memory_demo_dirs: Option<(PathBuf, PathBuf)>,
    /// Vault key whose saved graph layout is currently loaded (so switching
    /// scope or project reloads offsets once).
    memory_layout_key: Option<String>,

    /// Side-panel slide animation: 0 = hidden, 1 = fully open.
    panel_anim: f32,
    /// Whether the user is dragging the right panel's edge (custom resize).
    panel_resize_active: bool,
    /// Whether the user is dragging the left chat panel's edge.
    chat_resize_active: bool,
    /// The panel width when fully open (tracks the user's resize).
    panel_open_width: f32,
    /// When set, the panel snaps instead of animating.
    reduce_motion: bool,

    /// A folder picker running off the UI thread for a new or existing project.
    folder_rx: Option<Receiver<Option<PathBuf>>>,
    folder_pick: FolderPick,
    /// The folder chosen for a new project, awaiting a name.
    pending_project: Option<PathBuf>,
    rename_project_name: String,

    /// Per-chat tools-side state, parked while another conversation is active.
    workspaces: HashMap<SessionId, ChatWorkspace>,
    /// Per-chat terminal shells, parked alongside the workspaces.
    terminals: HashMap<SessionId, Terminal>,

    /// When set (`RUSH_DAEMON=1`), agent turns run in the `rushd` daemon over
    /// the named pipe instead of in-process.
    daemon: bool,
    /// A persistent daemon connection used for session persistence when
    /// `daemon` is set (the daemon serves several clients concurrently).
    daemon_client: Option<ide_server::proto::CoreClient>,

    rt: tokio::runtime::Runtime,
    probe_tx: Sender<(String, String)>,
    probe_rx: Receiver<(String, String)>,
    probe_status: Option<(String, String)>,

    models: Vec<String>,
    /// Last fetched model list per provider, for the Manage-models list.
    models_cache: HashMap<String, Vec<String>>,
    /// Providers with a model fetch in flight (avoids duplicate requests).
    models_fetching: HashSet<String>,
    models_tx: Sender<(String, Result<Vec<String>, String>)>,
    models_rx: Receiver<(String, Result<Vec<String>, String>)>,
    /// Fetched model metadata (context, modalities, capabilities).
    meta_tx: Sender<Result<Vec<(String, ModelMeta)>, String>>,
    meta_rx: Receiver<Result<Vec<(String, ModelMeta)>, String>>,
    meta_fetching: bool,
    meta_fetched: bool,
    /// Result of an in-flight update check: the latest release tag, or an error.
    update_tx: Sender<Result<String, String>>,
    update_rx: Receiver<Result<String, String>>,
    update_checking: bool,
    /// Set while restoring previously-open files, to avoid saving on each one.
    restoring_open_files: bool,
    /// The active editor's current vertical scroll offset and its key, captured
    /// each frame so it can be persisted for restore.
    active_scroll_key: Option<String>,
    active_scroll_y: f32,
    /// Whether the first-frame startup timing has been recorded.
    startup_logged: bool,
    /// Per-frame update times (ms) and how many more frames the typing/scroll
    /// latency harness should drive (§3 gate). Empty unless seeded.
    frame_ms: Vec<f32>,
    typing_frames_left: u32,
    /// Harness mode: 0 = plain repaint, 1 = insert a char per frame (typing),
    /// 2 = scroll a line per frame.
    typing_mode: u8,
    /// Fixed char position the typing harness edits (kept short so it measures
    /// relayout, not an ever-growing line), and an insert/remove toggle.
    typing_pos: Option<usize>,
    typing_toggle: bool,

    new_mcp_name: String,
    new_mcp_command: String,
    new_mcp_args: String,
    new_mcp_url: String,
    new_mcp_http: bool,

    palette_open: bool,
    palette_query: String,
    palette_index: usize,
}

impl RushApp {}
