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

use crate::highlight::{self, Language};
use crate::icons;
use crate::lsp::{language_id, path_key, LspManager, LspUpdate};
use crate::markdown;
use crate::onboarding::OnboardingArt;
use crate::theme;

use ide_terminal::Terminal;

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

/// A stable cache key for image bytes shown in the transcript.
fn image_key(media_type: &str, data: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    media_type.hash(&mut hasher);
    data.hash(&mut hasher);
    hasher.finish()
}

/// Fold the user's text and any attachments into one message body the agent
/// sees. Attachments are wrapped in tags so the model can tell them apart.
fn compose_user_message(text: &str, attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    if !text.is_empty() {
        out.push_str(text);
    }
    for attachment in attachments {
        if attachment.image.is_some() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "<attachment name=\"{}\">\n{}\n</attachment>",
            attachment.label, attachment.text
        ));
    }
    out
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

/// The `@` mention token ending at `caret` in `text`, if one is being typed.
/// Requires a word boundary before the `@` and no whitespace inside the token.
fn mention_at(text: &str, caret: usize) -> Option<Mention> {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let mut start = caret;
    let mut found = false;
    while start > 0 {
        let c = chars[start - 1];
        if c == '@' {
            start -= 1;
            found = true;
            break;
        }
        if c.is_whitespace() {
            break;
        }
        start -= 1;
    }
    if !found {
        return None;
    }
    if start > 0 && !chars[start - 1].is_whitespace() {
        return None;
    }
    let query: String = chars[start + 1..caret].iter().collect();
    Some(Mention {
        start,
        end: caret,
        query,
    })
}

/// Replace the mention token with `insert` plus a trailing space, and return the
/// new text with the caret char index just after the insertion.
fn apply_mention(text: &str, mention: &Mention, insert: &str) -> (String, usize) {
    let mut chars: Vec<char> = text.chars().collect();
    let start = mention.start.min(chars.len());
    let end = mention.end.min(chars.len()).max(start);
    let mut replacement: Vec<char> = insert.chars().collect();
    replacement.push(' ');
    let caret = start + replacement.len();
    chars.splice(start..end, replacement);
    (chars.into_iter().collect(), caret)
}

/// One row in the mention popup: icon, label, and a muted detail on the right.
fn mention_row(ui: &mut egui::Ui, item: &MentionItem, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    let active = selected || response.hovered();
    if active {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), theme::ELEVATED);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if active { theme::TEXT } else { theme::MUTED };
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 13.0, rect.center().y),
        13.0,
        color,
        item.icon,
    );
    let label = fit_text(ui, &item.label, rect.width() - 150.0, 12.0);
    ui.painter().text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        color,
    );
    if !item.detail.is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            &item.detail,
            egui::FontId::proportional(10.5),
            theme::MUTED,
        );
    }
    response
}

/// Decode an image file to RGBA for thumbnails/clipboard copy.
fn decode_image_rgba(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some((
        image.width() as usize,
        image.height() as usize,
        image.into_raw(),
    ))
}

/// A small generated gradient for the demo harness (no clipboard/file needed).
fn demo_image_attachment() -> ImageAttachment {
    let (width, height) = (160usize, 100usize);
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let fx = x as f32 / width as f32;
            let fy = y as f32 / height as f32;
            let band = if (y / 12) % 2 == 0 { 18.0 } else { 0.0 };
            rgba.extend_from_slice(&[
                (150.0 + 60.0 * fx + band) as u8,
                (80.0 + 50.0 * fy + band * 0.4) as u8,
                (60.0 + 35.0 * (1.0 - fx) + band * 0.2) as u8,
                255,
            ]);
        }
    }
    let data = encode_png_base64(width, height, &rgba).unwrap_or_default();
    ImageAttachment {
        label: "image.png".into(),
        media_type: "image/png".into(),
        data,
        width,
        height,
        rgba,
        texture: None,
    }
}

fn encode_png_base64(width: usize, height: usize, rgba: &[u8]) -> Option<String> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            rgba,
            width as u32,
            height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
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
    fn label(self) -> &'static str {
        match self {
            AgentMode::Plan => "Plan",
            AgentMode::Ask => "Ask",
            AgentMode::Auto => "Auto",
        }
    }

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

/// Settings entries whose label or keywords contain `query`.
fn settings_search(query: &str) -> Vec<(&'static str, SettingsSection)> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    SETTINGS_INDEX
        .iter()
        .filter(|(label, keywords, _)| {
            label.to_lowercase().contains(&needle) || keywords.to_lowercase().contains(&needle)
        })
        .map(|(label, _, section)| (*label, *section))
        .collect()
}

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
        }
    }
}

/// One open tab in the right tools panel: a kind (which picks the content and
/// the icon) plus a title, closed with the ✕ on the tab itself.
#[derive(Clone)]
struct ToolTab {
    kind: SidebarTab,
    title: String,
}

impl ToolTab {
    fn new(kind: SidebarTab) -> Self {
        Self {
            kind,
            title: kind.title().to_string(),
        }
    }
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
    /// Use the custom multi-cursor editor instead of `egui::TextEdit`.
    custom_editor: bool,
    /// Per-file custom-editor cursor state.
    editor_states: HashMap<String, crate::editor::EditorState>,
    /// A minimap click asked to scroll to this fraction of the file.
    pending_scroll_frac: Option<f32>,
    /// Last measured editor content height (for minimap scrolling).
    editor_content_height: f32,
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
    /// Decoded transcript images, keyed by a hash of their bytes.
    transcript_images: HashMap<u64, ImageAttachment>,

    /// When each dirty file was last mirrored to the crash-safe backup dir.
    last_backup: HashMap<PathBuf, Instant>,
    /// Backups found at startup whose files had unsaved changes.
    pending_restore: Vec<crate::backup::Backup>,

    /// Last status message. Kept for future surfacing (the footer is gone).
    #[allow(dead_code)]
    status: String,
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
    /// The Browser tab's last URL (opened in the default browser).
    browser_url: String,
    browser_history: Vec<String>,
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

impl RushApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let t0 = std::time::Instant::now();
        theme::apply(&cc.egui_ctx);
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "startup: theme");
        round_window_corners(cc);

        let core = {
            // In daemon mode the daemon owns providers, so the GUI boots a thin
            // core (no provider runtimes) and only builds them if it must fall
            // back to in-process turns (below).
            let daemon_on = daemon_enabled();
            if daemon_on {
                Core::boot_thin().unwrap_or_else(|err| {
                    tracing::error!(error = %err, "core boot failed, using defaults");
                    Core::from_config_thin(Config::with_defaults())
                })
            } else {
                Core::boot().unwrap_or_else(|err| {
                    tracing::error!(error = %err, "core boot failed, using defaults");
                    Core::from_config(Config::with_defaults())
                })
            }
        };
        // Apply the saved accessibility preferences (high contrast / text scale).
        theme::apply_prefs(
            &cc.egui_ctx,
            core.config().ui.high_contrast,
            core.config().ui.text_scale,
        );
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "startup: core");

        let provider_id = core.provider_ids().first().cloned().unwrap_or_default();
        let model = core
            .provider_config(&provider_id)
            .and_then(|p| p.default_model.clone())
            .unwrap_or_default();

        let last_project = core
            .config()
            .projects
            .iter()
            .max_by_key(|project| project.last_opened_ms)
            .map(|project| (project.id, project.path.clone()));

        let project_path = match &last_project {
            Some((_, path)) => path.display().to_string(),
            None => std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        };

        let mcp_configs: Vec<_> = core
            .config()
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .cloned()
            .collect();
        let mcp_rx = if mcp_configs.is_empty() {
            None
        } else {
            Some(spawn_mcp_connect(mcp_configs))
        };

        let (probe_tx, probe_rx) = std::sync::mpsc::channel::<(String, String)>();
        let (models_tx, models_rx) =
            std::sync::mpsc::channel::<(String, Result<Vec<String>, String>)>();
        let (meta_tx, meta_rx) =
            std::sync::mpsc::channel::<Result<Vec<(String, ModelMeta)>, String>>();
        let (update_tx, update_rx) = std::sync::mpsc::channel::<Result<String, String>>();

        let recent_models: Vec<(String, String)> = core
            .config()
            .providers
            .iter()
            .filter_map(|provider| {
                provider
                    .default_model
                    .clone()
                    .map(|model| (provider.id.clone(), model))
            })
            .collect();

        let mut app = Self {
            settings_provider: provider_id.clone(),
            core,
            provider_id,
            model,
            project_path,
            active_project: last_project.as_ref().map(|(id, _)| *id),
            session_id: None,
            open_chats: Vec::new(),
            files: Vec::new(),
            active_file: None,
            cursor: (1, 1),
            pending_goto_line: None,
            expanded_dirs: HashSet::new(),

            lsp: None,
            lsp_roots: Vec::new(),
            diagnostics: HashMap::new(),
            lsp_status: None,
            lsp_progress: None,
            lsp_dirty_at: None,
            lsp_opened: HashSet::new(),
            lsp_synced: HashMap::new(),
            lsp_request_id: 0,
            hover_request: None,
            definition_request: None,
            type_definition_request: None,
            implementation_request: None,
            references_request: None,
            references: Vec::new(),
            references_open: false,
            workspace_symbols_request: None,
            workspace_symbols: Vec::new(),
            workspace_symbols_open: false,
            workspace_query: String::new(),
            code_actions_request: None,
            code_actions: Vec::new(),
            code_actions_open: false,
            completion_request: None,
            completion_resolve: None,
            completion_hovered: None,
            hover_text: None,
            completion_items: Vec::new(),
            editor_rect: None,
            custom_editor: std::env::var_os("RUSH_TEXT_EDIT").is_none(),
            editor_states: HashMap::new(),
            pending_scroll_frac: None,
            editor_content_height: 0.0,
            pending_caret: None,
            signature_help: Vec::new(),
            signature_request: None,
            symbols: Vec::new(),
            symbols_request: None,
            symbols_path: None,
            format_request: None,
            rename_request: None,
            rename_open: false,
            rename_input: String::new(),

            search_query: String::new(),
            search_case: false,
            search_results: Vec::new(),

            project_load_rx: None,
            project_loading: None,
            git_refresh_rx: None,

            extra_tabs: vec![ToolTab::new(SidebarTab::New)],
            active_extra: Some(0),
            tab_drag: None,
            composer_tray_height: 132.0,

            show_home: false,
            show_chat_panel: true,
            chat_panel_width: 340.0,
            home_query: String::new(),
            home_extra: 0,
            show_help: false,
            show_context: false,
            show_agent_setup: false,
            agent_setup_step: 0,
            setup_tools_open: false,
            onboarding_art: OnboardingArt::default(),
            show_icons: std::env::var_os("RUSH_DEMO_ICONS").is_some(),
            model_menu_open: false,
            model_query: String::new(),
            model_button_rect: None,
            effort_menu_open: false,
            effort_button_rect: None,
            recent_models,
            chat: Vec::new(),
            input: String::new(),
            composer_input_id: None,
            mention: None,
            mention_index: 0,
            mention_input_rect: None,
            mention_symbols: None,
            mention_project: None,
            streaming: String::new(),
            reasoning: String::new(),
            activity: Vec::new(),
            turn_started: None,
            turn_usage: TokenUsage::default(),
            last_usage: None,
            context_used: 0,
            session_cost: 0.0,
            last_estimate: None,
            mode: AgentMode::Ask,
            effort: Effort::Medium,
            cancel: Arc::new(AtomicBool::new(false)),
            queued: Vec::new(),
            busy: false,
            retrying: None,
            retry_available: false,
            last_turn_error: None,
            rx: None,
            mcp_rx,
            approval_rx: None,
            pending_approval: None,
            daemon_approval_tx: None,
            pending_close: None,
            pending_quit: false,
            allow_quit: false,
            find_open: false,
            find_replace_open: false,
            find_query: String::new(),
            find_last_query: String::new(),
            find_replace: String::new(),
            find_matches: Vec::new(),
            find_index: 0,
            find_request_focus: false,
            pending_selection: None,
            attachments: Vec::new(),
            preview: None,
            transcript_images: HashMap::new(),
            last_backup: HashMap::new(),
            pending_restore: crate::backup::scan(),
            status: "ready".into(),
            toast: None,
            show_settings: false,
            logs_open: false,
            settings_section: SettingsSection::General,
            settings_query: String::new(),
            project_settings: ide_core::config::ProjectSettings::default(),
            show_integrations: false,
            integrations_query: String::new(),
            connect_provider: None,
            connect_key: String::new(),
            show_model_manager: false,
            manage_query: String::new(),
            manage_collapsed: HashSet::new(),

            git: None,
            git_selected: None,
            git_diff: None,
            git_message: String::new(),
            git_remote: None,
            github_login: None,
            github_check_rx: None,
            github_checked: false,

            change_ledger: ChangeLedger::new(),
            review: Vec::new(),
            show_review: false,
            review_ledger_seen: 0,
            review_side_by_side: false,

            terminal: None,
            terminal_focus: false,
            terminal_input_id: None,
            browser_url: String::new(),
            browser_history: Vec::new(),
            show_extras: true,
            terminal_scroll: 0,
            plan: Vec::new(),
            plan_open: false,
            memory_view: crate::memory_view::MemoryPanel::default(),
            memory_demo_dirs: None,
            memory_layout_key: None,
            panel_anim: 1.0,
            panel_open_width: 380.0,
            reduce_motion: false,
            folder_rx: None,
            folder_pick: FolderPick::NewProject,
            pending_project: None,
            rename_project_name: String::new(),

            workspaces: HashMap::new(),
            terminals: HashMap::new(),

            daemon: daemon_enabled(),
            daemon_client: None,

            rt: tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
            probe_tx: probe_tx.clone(),
            probe_rx,
            probe_status: None,

            models: Vec::new(),
            models_cache: HashMap::new(),
            models_fetching: HashSet::new(),
            models_tx,
            models_rx,
            meta_tx,
            meta_rx,
            meta_fetching: false,
            meta_fetched: false,
            update_tx,
            update_rx,
            update_checking: false,
            restoring_open_files: false,
            active_scroll_key: None,
            active_scroll_y: 0.0,
            startup_logged: false,
            frame_ms: Vec::new(),
            typing_frames_left: 0,
            typing_mode: 0,
            typing_pos: None,
            typing_toggle: false,

            new_mcp_name: String::new(),
            new_mcp_command: String::new(),
            new_mcp_args: String::new(),
            new_mcp_url: String::new(),
            new_mcp_http: false,

            palette_open: false,
            palette_query: String::new(),
            palette_index: 0,
        };

        // Connect (or start) the daemon up front, before any project/session
        // work, so the GUI and the process that runs agent turns stay in sync.
        if app.daemon {
            app.daemon_client = app.connect_or_spawn_daemon();
            if app.daemon_client.is_none() {
                tracing::warn!("daemon unavailable; falling back to in-process turns");
                app.daemon = false;
                // The core booted thin; build providers for in-process turns.
                app.core.reload_providers();
            }
        }

        // Desktop control's overlay/hotkey lives in the process that runs agent
        // tools: `rushd` in daemon mode (initialized there), or the GUI for
        // in-process turns. The demo harness skips it so screenshots stay
        // deterministic.
        if !app.daemon && !std::env::vars().any(|(key, _)| key.starts_with("RUSH_DEMO")) {
            ide_desktop::init();
        }

        let prefs = app.core.config().ui.clone();
        app.mode = AgentMode::from_key(&prefs.default_mode);
        app.show_extras = prefs.show_side_panel;
        app.reduce_motion = prefs.reduce_motion;
        app.panel_anim = if app.show_extras { 1.0 } else { 0.0 };

        if prefs.reopen_last_project {
            if let Some((project_id, _)) = last_project {
                app.core.load_sessions(project_id);
                app.resume_newest_session(project_id);
                app.refresh_git();
            }
        } else {
            app.active_project = None;
            app.session_id = None;
            app.show_home = true;
        }

        app.ensure_lsp();
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "startup: lsp");

        if let Some(path) = initial {
            if path.is_dir() {
                app.project_path = path.display().to_string();
                app.open_project();
            } else if path.is_file() {
                if let Some(parent) = path.parent() {
                    app.project_path = parent.display().to_string();
                    app.open_project();
                }
                app.open_file(path);
            }
        }

        // Restore the files that were open at the last quit (not in the demo
        // harness, which seeds its own deterministic state).
        let demo = std::env::vars().any(|(key, _)| key.starts_with("RUSH_DEMO"));
        if !demo && prefs.reopen_last_project {
            app.restore_open_files();
        }

        if std::env::var_os("RUSH_DEMO").is_some() {
            app.chat = demo_transcript();
            app.last_usage = Some(TokenUsage {
                input_tokens: 1240,
                output_tokens: 318,
                ..Default::default()
            });
            // Give the top strip a couple of open chats to show.
            let project = app
                .active_project
                .or_else(|| app.core.config().projects.first().map(|p| p.id))
                .unwrap_or_else(|| {
                    app.core
                        .config_mut()
                        .remember_project(std::env::current_dir().unwrap_or_default())
                });
            {
                app.active_project = Some(project);
                app.core.load_sessions(project);
                if app.core.sessions(project).is_empty() {
                    let a = app
                        .core
                        .create_session(project, "Rust IDE inspired by opencode");
                    let b = app.core.create_session(project, "Settings redesign");
                    app.open_chats.push(a.id);
                    app.open_chats.push(b.id);
                    app.session_id = Some(a.id);
                }
            }
        }
        if std::env::var_os("RUSH_DEMO_REVIEW").is_some() {
            app.seed_demo_review();
            app.review_side_by_side = true;
        }
        if std::env::var_os("RUSH_DEMO_SEARCH").is_some() {
            app.open_tool_tab(SidebarTab::Search);
            app.search_query = "ApprovalGate".into();
            app.run_search();
        }
        if std::env::var_os("RUSH_DEMO_MODEL").is_some() {
            app.model_menu_open = true;
        }
        if std::env::var_os("RUSH_DEMO_HOME").is_some() {
            app.show_home = true;
            // Seed a handful of projects and sessions so the dashboard shows
            // its real shape (avatars, selection, session list).
            if app.core.config().projects.is_empty() {
                for name in [
                    "IDE",
                    "Questions",
                    "MangaRecap",
                    "C:",
                    "Audio-Fixer",
                    "marko",
                    "Virtualdisk",
                    "Unturned Plugins",
                ] {
                    let id = app
                        .core
                        .config_mut()
                        .remember_project(format!("C:/demo/{name}"));
                    app.core.config_mut().set_project_name(id, name);
                }
                let _ = app.core.save();
            }
            if app.active_project.is_none() {
                app.active_project = app.core.config().projects.first().map(|p| p.id);
            }
            if let Some(id) = app.active_project {
                app.core.load_sessions(id);
                if app.core.sessions(id).is_empty() {
                    let a = app.core.create_session(id, "Rust IDE inspired by opencode");
                    let b = app.core.create_session(id, "Settings redesign");
                    app.open_chats.push(a.id);
                    app.open_chats.push(b.id);
                }
            }
        }
        if std::env::var_os("RUSH_DEMO_TABS").is_some() {
            app.open_tool_tab(SidebarTab::Browser);
            app.open_tool_tab(SidebarTab::Files);
            app.open_tool_tab(SidebarTab::Terminal);
            // Leave a blank "New tab" in front so its options page is shown.
            app.extra_tabs.push(ToolTab::new(SidebarTab::New));
            app.active_extra = Some(app.extra_tabs.len() - 1);
        }
        if std::env::var_os("RUSH_DEMO_MANYTABS").is_some() {
            for kind in [
                SidebarTab::Review,
                SidebarTab::Files,
                SidebarTab::Search,
                SidebarTab::Git,
                SidebarTab::Tools,
                SidebarTab::Terminal,
                SidebarTab::Browser,
                SidebarTab::New,
                SidebarTab::Review,
                SidebarTab::New,
            ] {
                app.extra_tabs.push(ToolTab::new(kind));
            }
            app.active_extra = Some(app.extra_tabs.len() - 1);
        }
        if std::env::var_os("RUSH_DEMO_CLOSED").is_some() {
            app.show_extras = false;
        }
        if std::env::var_os("RUSH_DEMO_CHAT_CLOSED").is_some() {
            app.show_chat_panel = false;
        }
        if std::env::var_os("RUSH_DEMO_EFFORT").is_some() {
            app.effort_menu_open = true;
        }
        if std::env::var_os("RUSH_DEMO_SETTINGS").is_some() {
            app.show_settings = true;
            if let Ok(section) = std::env::var("RUSH_SETTINGS_SECTION") {
                app.settings_section = match section.to_lowercase().as_str() {
                    "appearance" => SettingsSection::Appearance,
                    "controls" => SettingsSection::Controls,
                    "extensions" => SettingsSection::Extensions,
                    "languages" => SettingsSection::Languages,
                    "skills" => SettingsSection::Skills,
                    "about" => SettingsSection::About,
                    _ => SettingsSection::General,
                };
            }
            if let Ok(query) = std::env::var("RUSH_SETTINGS_QUERY") {
                app.settings_query = query;
            }
        }
        if std::env::var_os("RUSH_DEMO_PROBLEMS").is_some() {
            let path =
                std::path::PathBuf::from("C:/Users/marko/Downloads/IDE/crates/ide-gui/src/app.rs");
            let diagnostic =
                |line: u32, severity: u8, message: &str, source: &str| ide_lsp::Diagnostic {
                    range: ide_lsp::Range {
                        start: ide_lsp::Position { line, character: 4 },
                        end: ide_lsp::Position {
                            line,
                            character: 20,
                        },
                    },
                    severity: Some(severity),
                    message: message.into(),
                    source: Some(source.into()),
                };
            app.diagnostics.insert(
                path_key(&path),
                FileDiagnostics {
                    path,
                    items: vec![
                        diagnostic(
                            141,
                            1,
                            "mismatched types: expected `f32`, found `i32`",
                            "rustc",
                        ),
                        diagnostic(188, 2, "unused variable: `warnings`", "rustc"),
                        diagnostic(220, 1, "cannot find value `foo` in this scope", "rustc"),
                    ],
                },
            );
            app.lsp_status = Some("rust-analyzer ready".into());
            app.open_tool_tab(SidebarTab::Diagnostics);
        }
        if std::env::var_os("RUSH_DEMO_OUTLINE").is_some() {
            let path =
                std::path::PathBuf::from("C:/Users/marko/Downloads/IDE/crates/ide-gui/src/app.rs");
            app.files.push(OpenFile {
                path: path.clone(),
                buffer: ide_editor::TextBuffer::new(),
                dirty: false,
            });
            app.active_file = Some(0);
            let symbol = |name: &str, kind: u32, line: u32| ide_lsp::Symbol {
                name: name.into(),
                kind,
                line,
                uri: None,
            };
            app.symbols = vec![
                symbol("struct RushApp", 23, 318),
                symbol("impl RushApp", 23, 420),
                symbol("fn new", 12, 421),
                symbol("fn settings_page", 12, 460),
                symbol("fn editor_content", 12, 1010),
            ];
            app.symbols_path = Some(path);
            app.open_tool_tab(SidebarTab::Outline);
        }
        if std::env::var_os("RUSH_DEMO_FILES").is_some() {
            // Open the repo root as the project and a nested file, so the
            // explorer tree shows its folders expanded down to the file.
            let root = std::env::current_dir().unwrap_or_default();
            app.project_path = root.display().to_string();
            app.open_project();
            let file = root.join("crates/ide-gui/src/app.rs");
            if file.is_file() {
                app.open_file(file);
            }
            // Pair it with a conversation so the left chat panel has content.
            if std::env::var_os("RUSH_DEMO").is_some() {
                app.chat = demo_transcript();
                app.last_usage = Some(TokenUsage {
                    input_tokens: 1240,
                    output_tokens: 318,
                    ..Default::default()
                });
            }
            // Show a second workspace root (multi-root explorer).
            if std::env::var_os("RUSH_DEMO_MULTIROOT").is_some() {
                app.project_settings.extra_roots.push(root.join("scripts"));
            }
            // Project ignore rule (explorer/palette/search skip the name).
            if std::env::var_os("RUSH_DEMO_IGNORE").is_some() {
                let name = std::env::var("RUSH_IGNORE").unwrap_or_else(|_| "crates".into());
                app.project_settings.ignore.push(name);
            }
        }
        // Open the command palette with a query (file mode).
        if std::env::var_os("RUSH_DEMO_PALETTE").is_some() {
            app.palette_open = true;
            app.palette_query =
                std::env::var("RUSH_PALETTE_QUERY").unwrap_or_else(|_| "app".into());
        }
        if std::env::var_os("RUSH_DEMO_LOGS").is_some() {
            app.logs_open = true;
        }
        if std::env::var_os("RUSH_DEMO_CONTEXT").is_some() {
            app.last_estimate = Some(ide_agent::RequestEstimate {
                system: 2_400,
                conversation: 9_800,
                tools: 5_100,
            });
            app.show_context = true;
        }
        if std::env::var_os("RUSH_DEMO_AGENT_SETUP").is_some() {
            app.show_agent_setup = true;
            app.agent_setup_step = std::env::var("RUSH_SETUP_STEP")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0)
                .min(2);
            app.setup_tools_open = std::env::var_os("RUSH_SETUP_TOOLS").is_some();
        }
        // Accessibility demo: force high contrast and/or a text scale for shots.
        let demo_scale = std::env::var("RUSH_TEXT_SCALE")
            .ok()
            .and_then(|value| value.parse::<f32>().ok());
        let demo_hc = std::env::var_os("RUSH_HIGH_CONTRAST").is_some();
        if demo_hc || demo_scale.is_some() {
            let ui = &mut app.core.config_mut().ui;
            if demo_hc {
                ui.high_contrast = true;
            }
            if let Some(scale) = demo_scale {
                ui.text_scale = scale;
            }
            let (hc, scale) = (ui.high_contrast, ui.text_scale);
            theme::apply_prefs(&cc.egui_ctx, hc, scale);
        }
        if std::env::var_os("RUSH_DEMO_MINIMAP").is_some() {
            let path = std::path::PathBuf::from(
                "C:/Users/marko/Downloads/IDE/crates/ide-lsp/src/client.rs",
            );
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            app.files.push(OpenFile {
                path: path.clone(),
                buffer: ide_editor::TextBuffer::from_str(&text),
                dirty: false,
            });
            app.active_file = Some(0);
            let diagnostic = |line: u32, severity: u8| ide_lsp::Diagnostic {
                range: ide_lsp::Range {
                    start: ide_lsp::Position { line, character: 0 },
                    end: ide_lsp::Position { line, character: 1 },
                },
                severity: Some(severity),
                message: "sample".into(),
                source: Some("rustc".into()),
            };
            app.diagnostics.insert(
                path_key(&path),
                FileDiagnostics {
                    path,
                    items: vec![diagnostic(40, 1), diagnostic(120, 2), diagnostic(300, 1)],
                },
            );
            app.show_chat_panel = true;
            app.focus_explorer();
        }
        if std::env::var_os("RUSH_DEMO_INTEGRATIONS").is_some() {
            app.show_integrations = true;
        }
        if std::env::var_os("RUSH_DEMO_CONNECT").is_some() {
            app.open_integrations_for("anthropic");
        }
        if std::env::var_os("RUSH_DEMO_MODELS").is_some() {
            app.show_model_manager = true;
            app.fetch_all_models();
        }
        if std::env::var_os("RUSH_DEMO_NEWPROJECT").is_some() {
            app.pending_project = Some(std::path::PathBuf::from(
                "C:/Users/marko/Projects/refactor-parser",
            ));
            app.rename_project_name = "refactor-parser".into();
        }
        if std::env::var_os("RUSH_DEMO_PLAN").is_some() {
            app.chat = demo_transcript();
            app.plan = vec![
                TodoItem::new("Read the provider config", TaskStatus::Completed),
                TodoItem::new("Add the GitHub integration", TaskStatus::Completed),
                TodoItem {
                    content: "Wire the model visibility toggle".into(),
                    status: TaskStatus::InProgress,
                    active_form: Some("Wiring the model visibility toggle".into()),
                },
                TodoItem::new("Run the workspace tests", TaskStatus::Pending),
            ];
        }
        if std::env::var_os("RUSH_DEMO_TERM").is_some() {
            app.open_tool_tab(SidebarTab::Terminal);
            app.ensure_terminal();
            app.terminal_focus = true;
            if let Some(terminal) = app.terminal.as_mut() {
                terminal.input(b"Get-ChildItem | Select-Object -First 8\r");
            }
        }
        if std::env::var_os("RUSH_DEMO_BROWSER").is_some() {
            app.open_tool_tab(SidebarTab::Browser);
            app.browser_url = "localhost:5173".into();
        }
        if std::env::var_os("RUSH_DEMO_DIFF").is_some() {
            app.open_tool_tab(SidebarTab::Review);
        }
        if std::env::var_os("RUSH_DEMO_MEMORY").is_some() {
            app.seed_demo_memory();
        }
        if std::env::var_os("RUSH_DEMO_ERROR").is_some() {
            app.toast = Some(Toast {
                message: "Couldn’t reach the provider — check the API key for “anthropic”.".into(),
                born: std::time::Instant::now(),
                sticky: true,
                kind: ToastKind::Error,
            });
        }
        if std::env::var_os("RUSH_DEMO_RETRY").is_some() {
            // The composer's retry chip after a failed turn.
            app.retry_available = true;
            app.last_turn_error =
                Some("provider returned 429 (rate limited), no healthy key left".into());
        }
        if std::env::var_os("RUSH_DEMO_SUCCESS").is_some() {
            app.toast = Some(Toast {
                message: "Connected Anthropic".into(),
                born: std::time::Instant::now(),
                sticky: true,
                kind: ToastKind::Success,
            });
        }
        // The Help reference dialog, over Home.
        if std::env::var_os("RUSH_DEMO_HELP").is_some() {
            app.show_home = true;
            app.show_help = true;
        }
        // Open a file with unsaved edits and show the close-confirmation dialog.
        if std::env::var_os("RUSH_DEMO_UNSAVED").is_some() {
            let root = std::env::current_dir().unwrap_or_default();
            let file = root.join("src/theme.rs");
            if file.is_file() {
                app.open_file(file);
            }
            if let Some(active) = app.active_file {
                app.files[active].dirty = true;
                app.pending_close = Some(active);
            }
        }
        // Open the find bar with a query and highlighted matches.
        if std::env::var_os("RUSH_DEMO_FIND").is_some() {
            let root = std::env::current_dir().unwrap_or_default();
            let file = root.join("src/theme.rs");
            if file.is_file() {
                app.open_file(file);
            }
            app.find_open = true;
            app.find_replace_open = true;
            app.find_query = "Color32".into();
            app.recompute_find();
        }
        // Attach the active file to the composer as context.
        if std::env::var_os("RUSH_DEMO_ATTACH").is_some() {
            let root = std::env::current_dir().unwrap_or_default();
            let file = root.join("src/theme.rs");
            if file.is_file() {
                app.open_file(file);
            }
            app.input = "Summarize the attached file.".into();
            app.attach_active_file();
        }
        if std::env::var_os("RUSH_DEMO_IMAGE").is_some() {
            let image = demo_image_attachment();
            if std::env::var_os("RUSH_DEMO_IMAGE_PREVIEW").is_some() {
                app.preview = Some(image.clone());
            }
            app.attachments.push(Attachment {
                label: image.label.clone(),
                text: String::new(),
                image: Some(image),
            });
            app.input = "What is in this image?".into();
        }
        if std::env::var_os("RUSH_DEMO_IMAGE_SENT").is_some() {
            // A sent user turn with an image, so shots exercise the transcript
            // thumbnail path without a provider turn.
            let image = demo_image_attachment();
            app.chat.push(Message {
                role: Role::User,
                content: vec![
                    ContentBlock::Text {
                        text: "What is in this image?".into(),
                    },
                    ContentBlock::Image {
                        media_type: image.media_type.clone(),
                        data: image.data.clone(),
                    },
                ],
                meta: None,
            });
        }
        // Open a synthetic large file to exercise large-file mode.
        if std::env::var_os("RUSH_DEMO_LARGE").is_some() {
            let path = std::env::temp_dir().join("rush-large-demo.rs");
            let mut text = String::new();
            while text.len() < LARGE_FILE_CHARS + 50_000 {
                text.push_str("pub fn demo(x: u32) -> u32 { x + 1 } // padding padding\n");
            }
            if std::fs::write(&path, text).is_ok() {
                app.open_file(path);
            }
        }
        // Per-frame typing/scroll latency harness: open a 10k-line file and drive
        // continuous repaints, then write p50/p95/max to `<config>/frame_ms.txt`.
        if std::env::var_os("RUSH_DEMO_TYPING").is_some() {
            let path = std::env::temp_dir().join("rush-typing-demo.rs");
            let mut text = String::new();
            for i in 0..10_000 {
                text.push_str(&format!(
                    "    let value_{i} = compute(alpha, beta, gamma); // line {i}\n"
                ));
            }
            text.push_str("fn compute(a: u32, b: u32, c: u32) -> u32 { a + b + c }\n");
            if std::fs::write(&path, text).is_ok() {
                app.open_file(path);
            }
            app.typing_frames_left = 900;
            let mode = std::env::var("RUSH_DEMO_TYPING")
                .unwrap_or_default()
                .to_lowercase();
            app.typing_mode = match mode.as_str() {
                "type" | "1" => 1,
                "scroll" | "2" => 2,
                _ => 0,
            };
        }
        // Jump the caret to a line (reveal scrolls there) — for visual checks of
        // the scrolled viewport.
        if let Ok(line) = std::env::var("RUSH_DEMO_GOTO") {
            if let Ok(line) = line.parse::<usize>() {
                if let Some(index) = app.active_file {
                    let key = path_key(&app.files[index].path);
                    let caret = app.files[index].buffer.line_to_char(line);
                    let mut state = crate::editor::EditorState::default();
                    state.reset(caret);
                    app.editor_states.insert(key, state);
                }
            }
        }
        // Open the bundled sample project (visual check + onboarding demo).
        if std::env::var_os("RUSH_DEMO_SAMPLE").is_some() {
            app.open_sample_project();
        }
        // One flag that fills every surface at once: a fake project on disk,
        // projects + sessions on Home, a rich transcript, a project memory vault,
        // an open file, a review and the tools panel.
        if std::env::var_os("RUSH_DEMO_FULL").is_some() {
            app.seed_demo_full();
        }
        // If a turn survived a previous GUI, attach to it instead of starting
        // fresh: closing and reopening the window must not lose an in-flight
        // turn.
        if app.daemon_client.is_some() {
            app.reattach_daemon_turn();
        }

        // Kick off a turn at startup, so a headless harness can exercise the
        // agent path (in-process or, with `RUSH_DAEMON`, over the pipe).
        if std::env::var_os("RUSH_DEMO_SEND").is_some() {
            app.input = "say hi".into();
            app.send();
        }

        tracing::info!(ms = t0.elapsed().as_millis() as u64, "startup: new done");
        app
    }

    /// Connect to the daemon, starting `rushd` (a binary next to this one) if
    /// the pipe is not already served. The daemon is left running: it is a
    /// shared service, and keeping it alive is what lets the GUI reattach.
    fn connect_or_spawn_daemon(&self) -> Option<ide_server::proto::CoreClient> {
        let pipe = ide_server::transport::DEFAULT_PIPE;
        if let Ok(client) = self
            .rt
            .block_on(ide_server::proto::CoreClient::connect_once(pipe))
        {
            return Some(client);
        }

        let exe = std::env::current_exe()
            .ok()?
            .with_file_name(if cfg!(windows) { "rushd.exe" } else { "rushd" });
        if !exe.exists() {
            tracing::warn!(path = %exe.display(), "rushd not found next to the GUI");
            return None;
        }
        let mut command = std::process::Command::new(&exe);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // `rushd` is a background service: never pop a console window.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        match command.spawn() {
            Ok(_child) => tracing::info!(path = %exe.display(), "spawned rushd"),
            Err(err) => {
                tracing::warn!(error = %err, "failed to spawn rushd");
                return None;
            }
        }
        self.rt
            .block_on(ide_server::proto::CoreClient::connect(pipe))
            .ok()
    }

    /// Restart the daemon so it re-reads config-derived state (notably the MCP
    /// server list) at boot. Any in-flight turn is lost; callers use this for
    /// deliberate settings changes.
    fn restart_daemon(&mut self) {
        if !self.daemon {
            return;
        }
        self.daemon_client = None;
        #[cfg(windows)]
        let _ = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut command = std::process::Command::new("taskkill");
            command
                .args(["/IM", "rushd.exe", "/F"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
        };
        std::thread::sleep(std::time::Duration::from_millis(400));
        self.daemon_client = self.connect_or_spawn_daemon();
        self.daemon = self.daemon_client.is_some();
        if !self.daemon {
            // Daemon gone: make sure the core can run in-process turns.
            self.core.reload_providers();
        }
    }

    /// Persist the config in-process and, in daemon mode, push it to the daemon
    /// so its providers/skills stay in sync with the GUI.
    fn save_config(&mut self) {
        if let Err(err) = self.core.save() {
            tracing::warn!(error = %err, "failed to save config");
        }
        if self.daemon_client.is_some() {
            let config = self.core.config().clone();
            if let Some(client) = self.daemon_client.as_mut() {
                if let Err(err) = self.rt.block_on(client.set_config(&config)) {
                    tracing::warn!(error = %err, "failed to push config to the daemon");
                }
            }
        }
    }

    fn active_project_path(&self) -> PathBuf {
        let Some(id) = self.active_project else {
            return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        };
        self.core
            .config()
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.path.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    /// Open a native folder picker off the UI thread so the user can create and
    /// choose a folder for a new project. On Windows the dialog offers "New
    /// folder", so the folder can be named right there.
    fn new_project(&mut self) {
        if self.folder_rx.is_some() {
            return;
        }
        self.folder_pick = FolderPick::NewProject;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose or create a project folder")
                .pick_folder();
            let _ = tx.send(picked);
        });
        self.folder_rx = Some(rx);
        self.status = "choosing a project folder…".into();
    }

    /// Open a native folder picker and switch the project to the chosen folder.
    fn choose_project_folder(&mut self) {
        if self.folder_rx.is_some() {
            return;
        }
        self.folder_pick = FolderPick::OpenProject;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Open a folder as the project")
                .pick_folder();
            let _ = tx.send(picked);
        });
        self.folder_rx = Some(rx);
        self.status = "choosing a folder…".into();
    }

    /// Poll the folder picker; a new project asks for a name, while opening a
    /// project switches to the chosen folder directly.
    fn poll_folder_picker(&mut self) {
        let picked = match &self.folder_rx {
            Some(rx) => match rx.try_recv() {
                Ok(value) => value,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            },
            None => return,
        };
        self.folder_rx = None;
        let Some(path) = picked else {
            return;
        };
        match self.folder_pick {
            FolderPick::NewProject => {
                self.rename_project_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                self.pending_project = Some(path);
            }
            FolderPick::OpenProject => {
                self.open_project_at(path, true);
                self.focus_explorer();
                self.show_home = false;
            }
        }
    }

    /// Confirm a chosen folder: add it as a project (optionally renamed) and open it.
    fn new_project_modal(&mut self, ctx: &egui::Context) {
        let Some(path) = self.pending_project.clone() else {
            return;
        };
        let mut create = false;
        let mut cancel = false;
        let closed = modal(ctx, "new-project", "New project", 460.0, |ui| {
            ui.label(
                egui::RichText::new("The project folder")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.label(
                egui::RichText::new(path.display().to_string())
                    .monospace()
                    .size(11.5)
                    .color(theme::TEXT),
            );
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Project name").strong().size(12.5));
            ui.add(
                egui::TextEdit::singleline(&mut self.rename_project_name)
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                egui::RichText::new("Defaults to the folder name.")
                    .color(theme::MUTED)
                    .size(10.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Create project").clicked() {
                        create = true;
                    }
                });
            });
        });

        if create {
            let name = self.rename_project_name.trim().to_string();
            let id = self.core.open_project(path.clone());
            if !name.is_empty() {
                self.core.config_mut().set_project_name(id, &name);
                self.save_config();
            }
            self.active_project = Some(id);
            self.project_path = path.display().to_string();
            self.resume_newest_session(id);
            self.show_home = false;
            self.status = format!("created project “{name}”");
            self.pending_project = None;
        } else if cancel || closed {
            self.pending_project = None;
        }
    }

    fn rename_modal(&mut self, ctx: &egui::Context) {
        if !self.rename_open {
            return;
        }
        let mut submit = false;
        let mut cancel = false;
        let closed = modal(ctx, "rename", "Rename symbol", 420.0, |ui| {
            ui.label(egui::RichText::new("New name").strong().size(12.5));
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.rename_input).desired_width(f32::INFINITY),
            );
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
            response.request_focus();
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Rename").clicked() {
                        submit = true;
                    }
                });
            });
        });
        if submit {
            self.rename_open = false;
            let name = self.rename_input.clone();
            self.request_rename(name);
        } else if cancel || closed {
            self.rename_open = false;
        }
    }

    /// Write one open file to disk. Returns whether it succeeded.
    fn save_file_at(&mut self, index: usize) -> bool {
        let result = match self.files.get(index) {
            Some(file) => std::fs::write(&file.path, file.buffer.text().as_bytes()),
            None => return false,
        };
        match result {
            Ok(()) => {
                if let Some(file) = self.files.get_mut(index) {
                    file.dirty = false;
                    crate::backup::remove(&file.path);
                }
                self.lsp_change_active();
                true
            }
            Err(err) => {
                self.report_error(format!("save failed: {err}"));
                false
            }
        }
    }

    /// Mirror dirty buffers to the backup dir every couple of seconds so a
    /// crash/force-quit can be recovered on the next launch.
    fn autosave_backups(&mut self) {
        let now = Instant::now();
        let mut due: Vec<(PathBuf, String)> = Vec::new();
        for file in &self.files {
            if !file.dirty {
                continue;
            }
            let stale = self
                .last_backup
                .get(&file.path)
                .map(|last| now.duration_since(*last).as_secs_f32() >= 2.0)
                .unwrap_or(true);
            if stale {
                due.push((file.path.clone(), file.buffer.text()));
            }
        }
        for (path, text) in due {
            if crate::backup::write(&path, &text).is_ok() {
                self.last_backup.insert(path, now);
            }
        }
    }

    /// Offer to restore buffers that were dirty when the app last exited.
    fn restore_window(&mut self, ctx: &egui::Context) {
        if self.pending_restore.is_empty() {
            return;
        }
        let count = self.pending_restore.len();
        let names: Vec<String> = self
            .pending_restore
            .iter()
            .map(|backup| {
                backup
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| backup.path.display().to_string())
            })
            .collect();
        let mut restore = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(
            ctx,
            "restore-backups",
            "Recover unsaved changes",
            520.0,
            |ui| {
                let noun = if count == 1 { "file had" } else { "files had" };
                ui.label(
                    egui::RichText::new(format!(
                        "{count} {noun} unsaved changes when Rush last exited."
                    ))
                    .size(13.0),
                );
                ui.add_space(6.0);
                for name in &names {
                    ui.label(egui::RichText::new(name).color(theme::MUTED).size(11.5));
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                    if theme::ghost_button(ui, "Discard").clicked() {
                        discard = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::primary_button(ui, "Restore").clicked() {
                            restore = true;
                        }
                    });
                });
            },
        );

        if restore {
            let backups = std::mem::take(&mut self.pending_restore);
            for backup in backups {
                crate::backup::remove(&backup.path);
                self.open_file(backup.path.clone());
                if let Some(index) = self.files.iter().position(|file| file.path == backup.path) {
                    self.files[index].buffer = ide_editor::TextBuffer::from_str(&backup.text);
                    self.files[index].dirty = true;
                }
            }
            self.status = "restored unsaved changes".into();
        } else if discard {
            for backup in &self.pending_restore {
                crate::backup::remove(&backup.path);
            }
            self.pending_restore.clear();
        } else if cancel || closed {
            // Leave the backups on disk; they are offered again next launch.
            self.pending_restore.clear();
        }
    }

    /// Confirm closing one file that has unsaved edits.
    fn close_confirm_window(&mut self, ctx: &egui::Context) {
        let Some(index) = self.pending_close else {
            return;
        };
        if index >= self.files.len() {
            self.pending_close = None;
            return;
        }
        let name = self.files[index]
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "this file".to_string());

        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(ctx, "close-confirm", "Unsaved changes", 460.0, |ui| {
            ui.label(egui::RichText::new(format!("“{name}” has unsaved changes.")).size(13.0));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Save it before closing?")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if theme::ghost_button(ui, "Discard").clicked() {
                    discard = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Save").clicked() {
                        save = true;
                    }
                });
            });
        });

        if save {
            if self.save_file_at(index) {
                self.do_close_file(index);
            }
            self.pending_close = None;
        } else if discard {
            self.do_close_file(index);
            self.pending_close = None;
        } else if cancel || closed {
            self.pending_close = None;
        }
    }

    /// Confirm quitting while files have unsaved edits.
    fn quit_confirm_window(&mut self, ctx: &egui::Context) {
        if !self.pending_quit {
            return;
        }
        let dirty = self.files.iter().filter(|file| file.dirty).count();
        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(ctx, "quit-confirm", "Unsaved changes", 480.0, |ui| {
            let noun = if dirty == 1 { "file has" } else { "files have" };
            ui.label(egui::RichText::new(format!("{dirty} {noun} unsaved changes.")).size(13.0));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Save them before quitting?")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if theme::ghost_button(ui, "Discard all").clicked() {
                    discard = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Save all").clicked() {
                        save = true;
                    }
                });
            });
        });

        if save {
            self.save_all();
            if self.any_dirty() {
                // A write failed; keep the dialog up and let the user retry.
                return;
            }
            self.pending_quit = false;
            self.allow_quit = true;
            self.flush_scroll();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if discard {
            for file in &self.files {
                if file.dirty {
                    crate::backup::remove(&file.path);
                }
            }
            self.pending_quit = false;
            self.allow_quit = true;
            self.flush_scroll();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel || closed {
            self.pending_quit = false;
        }
    }

    fn open_project(&mut self) {
        let raw = self.project_path.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let path = PathBuf::from(&raw);
        if !path.is_dir() {
            self.report_error(format!("not a directory: {raw}"));
            return;
        }
        self.open_project_at(path, false);
    }

    /// Open `path` as the active project. With `exact`, skip the "reuse a
    /// containing project" heuristic so a nested folder (e.g. the bundled sample
    /// inside the repo) can be its own project rather than snapping to its parent.
    fn open_project_at(&mut self, mut path: PathBuf, exact: bool) {
        if !exact {
            // If a known project contains this folder, reuse it instead of
            // nesting a second project inside the first (e.g. opening `src/main.rs`).
            if let Some(existing) = self
                .core
                .config()
                .projects
                .iter()
                .filter(|project| path.starts_with(&project.path))
                .max_by_key(|project| project.path.components().count())
            {
                path = existing.path.clone();
            }
        }
        self.project_path = path.display().to_string();

        let id = self.core.open_project(path);
        self.active_project = Some(id);
        self.project_settings =
            ide_core::config::ProjectSettings::load(&self.active_project_path())
                .unwrap_or_default();
        if let Some(mode) = self.project_settings.default_mode.clone() {
            self.mode = AgentMode::from_key(&mode);
        }
        self.resume_newest_session(id);
        self.ensure_lsp();
        self.save_config();
        self.refresh_git();
        self.status = format!("opened {}", self.project_path);
    }

    fn resume_newest_session(&mut self, project_id: ProjectId) {
        self.refresh_sessions(project_id);
        let newest = self
            .project_sessions(project_id)
            .into_iter()
            .max_by_key(|session| session.updated_ms);

        match newest {
            Some(session) => {
                let project_id = session.project_id;
                let session = self
                    .load_full_session(project_id, session.id)
                    .unwrap_or(session);
                self.switch_to_session(session.id);
                self.ensure_open_chat(session.id);
                self.chat = session.messages;
                self.status = format!("resumed “{}”", session.title);
            }
            None => {
                let Some(session) = self.new_session(project_id, "New session") else {
                    return;
                };
                self.switch_to_session(session.id);
                self.ensure_open_chat(session.id);
                self.chat.clear();
            }
        }
    }

    /// The cached session list for a project (in-process). Refreshed explicitly
    /// after writes so the hot UI path never does IPC.
    fn project_sessions(&mut self, project: ProjectId) -> Vec<ide_core::Session> {
        self.core.sessions(project).to_vec()
    }

    /// Find a session in any project's in-memory cache. Open chat tabs are
    /// global, so the strip must be able to show sessions from projects other
    /// than the active one.
    fn find_session_in_cache(&self, id: SessionId) -> Option<ide_core::Session> {
        self.core.config().projects.iter().find_map(|project| {
            self.core
                .sessions(project.id)
                .iter()
                .find(|session| session.id == id)
                .cloned()
        })
    }

    /// Load a session's full history (the list is metadata-only): ask the daemon
    /// when connected, else the in-process SQLite store, and cache the result.
    fn load_full_session(
        &mut self,
        project: ProjectId,
        id: SessionId,
    ) -> Option<ide_core::Session> {
        let from_daemon = {
            match self.daemon_client.as_mut() {
                Some(client) => self.rt.block_on(client.session(project, id)).ok().flatten(),
                None => None,
            }
        };
        if let Some(session) = from_daemon {
            let mut list = self.core.sessions(project).to_vec();
            match list.iter_mut().find(|existing| existing.id == id) {
                Some(slot) => *slot = session.clone(),
                None => list.push(session.clone()),
            }
            self.core.set_sessions(project, list);
            return Some(session);
        }
        self.core.open_session(project, id)
    }

    /// Pull a project's sessions from the daemon (else disk) into the cache.
    fn refresh_sessions(&mut self, project: ProjectId) {
        if let Some(client) = self.daemon_client.as_mut() {
            if let Ok(sessions) = self.rt.block_on(client.sessions(project)) {
                self.core.set_sessions(project, sessions);
                return;
            }
        }
        self.core.load_sessions(project);
    }

    /// Create and persist a session (through the daemon when enabled).
    fn new_session(&mut self, project: ProjectId, title: &str) -> Option<ide_core::Session> {
        if let Some(client) = self.daemon_client.as_mut() {
            if let Ok(session) = self.rt.block_on(client.create_session(project, title)) {
                self.refresh_sessions(project);
                return Some(session);
            }
        }
        let session = self.core.create_session(project, title);
        Some(session)
    }

    /// Replace a session's messages and persist it (through the daemon when
    /// enabled).
    fn persist_messages(
        &mut self,
        project: ProjectId,
        session: SessionId,
        messages: Vec<Message>,
    ) -> Result<(), String> {
        if let Some(client) = self.daemon_client.as_mut() {
            let result = self
                .rt
                .block_on(client.save_messages(project, session, &messages));
            self.refresh_sessions(project);
            return result;
        }
        self.core
            .save_messages(project, session, messages)
            .map_err(|err| err.to_string())
    }

    /// Start (or restart) the language server for the active project root.
    fn ensure_lsp(&mut self) {
        let roots = self.workspace_roots();
        if self.lsp.is_some() && self.lsp_roots == roots {
            return;
        }
        self.lsp = None;
        self.lsp_roots = roots.clone();
        self.diagnostics.clear();
        self.lsp_opened.clear();
        self.lsp_status = None;
        let configs = self.core.config().lsp_servers.clone();
        if configs.iter().any(|config| config.enabled) {
            self.lsp = Some(LspManager::start(configs, roots));
        }
    }

    /// The LSP workspace roots: the project root first (the fallback), then any
    /// extra workspace roots that exist as directories.
    fn workspace_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.active_project_path()];
        for extra in &self.project_settings.extra_roots {
            if extra.is_dir() && !roots.iter().any(|root| root == extra) {
                roots.push(extra.clone());
            }
        }
        roots
    }

    /// Tell the server about a newly opened (or activated) file.
    fn lsp_open_active(&mut self, index: usize) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        let Some(language) = language_id(&file.path) else {
            return;
        };
        let Some(lsp) = &self.lsp else {
            return;
        };
        let key = path_key(&file.path);
        let current = file.buffer.text();
        if self.lsp_opened.contains(&key) {
            let change = self.incremental_change(&key, &current);
            lsp.change(&file.path, &current, change);
        } else {
            lsp.open(&file.path, language, &current);
            self.lsp_opened.insert(key.clone());
        }
        self.lsp_synced.insert(key, current);
    }

    /// Diff the current text against what the server last saw, as one range
    /// replacement (common prefix/suffix). `None` when there is no change or no
    /// baseline.
    fn incremental_change(&self, key: &str, new: &str) -> Option<crate::lsp::TextChange> {
        let old = self.lsp_synced.get(key)?;
        diff_change(old, new)
    }

    /// Push the active buffer's current text to the server.
    fn lsp_change_active(&mut self) {
        // `lsp_open_active` sends `didChange` when the file is already open and
        // `didOpen` otherwise, so a never-synced buffer is not silently skipped.
        if let Some(index) = self.active_file {
            self.lsp_open_active(index);
        }
    }

    fn poll_lsp(&mut self) {
        let updates = match self.lsp.as_ref() {
            Some(lsp) => lsp.poll(),
            None => return,
        };
        for update in updates {
            match update {
                LspUpdate::Diagnostics { path, items } => {
                    self.diagnostics
                        .insert(path_key(&path), FileDiagnostics { path, items });
                }
                LspUpdate::Status(status) => {
                    self.lsp_status = Some(status);
                    self.lsp_progress = None;
                }
                LspUpdate::Progress(text) => self.lsp_progress = text,
                LspUpdate::Failed { language, message } => {
                    self.lsp_status = Some(format!("{language}: {message}"));
                }
                LspUpdate::Hover { id, text } => {
                    if self.hover_request == Some(id) {
                        self.hover_request = None;
                        self.hover_text = text;
                    }
                }
                LspUpdate::Definition { id, locations } => {
                    if self.definition_request == Some(id) {
                        self.definition_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no definition found".into(),
                        }
                    }
                }
                LspUpdate::TypeDefinition { id, locations } => {
                    if self.type_definition_request == Some(id) {
                        self.type_definition_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no type definition found".into(),
                        }
                    }
                }
                LspUpdate::Implementation { id, locations } => {
                    if self.implementation_request == Some(id) {
                        self.implementation_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no implementation found".into(),
                        }
                    }
                }
                LspUpdate::References { id, locations } => {
                    if self.references_request == Some(id) {
                        self.references_request = None;
                        self.status = format!("{} reference(s)", locations.len());
                        self.references = locations;
                        self.references_open = true;
                    }
                }
                LspUpdate::WorkspaceSymbols { id, symbols } => {
                    if self.workspace_symbols_request == Some(id) {
                        self.workspace_symbols_request = None;
                        self.workspace_symbols = symbols;
                    }
                }
                LspUpdate::CodeActions { id, actions } => {
                    if self.code_actions_request == Some(id) {
                        self.code_actions_request = None;
                        if actions.is_empty() {
                            self.status = "no code actions".into();
                        }
                        self.code_actions = actions;
                        self.code_actions_open = !self.code_actions.is_empty();
                    }
                }
                LspUpdate::Completion { id, items } => {
                    if self.completion_request == Some(id) {
                        self.completion_request = None;
                        self.completion_resolve = None;
                        self.completion_hovered = None;
                        if items.is_empty() {
                            self.status = "no completions".into();
                        }
                        self.completion_items = items;
                    }
                }
                LspUpdate::CompletionResolved {
                    id,
                    index,
                    documentation,
                    detail,
                } => {
                    if self.completion_resolve == Some((id, index)) {
                        self.completion_resolve = None;
                        if let Some(item) = self.completion_items.get_mut(index) {
                            if item.documentation.is_none() {
                                item.documentation = documentation;
                            }
                            if item.detail.is_none() {
                                item.detail = detail;
                            }
                        }
                    }
                }
                LspUpdate::SignatureHelp { id, signatures } => {
                    if self.signature_request == Some(id) {
                        self.signature_request = None;
                        self.signature_help = signatures;
                    }
                }
                LspUpdate::Symbols { id, symbols } => {
                    if self.symbols_request == Some(id) {
                        self.symbols_request = None;
                        self.symbols_path = self
                            .active_file
                            .and_then(|index| self.files.get(index))
                            .map(|file| file.path.clone());
                        self.symbols = symbols;
                    }
                }
                LspUpdate::Format { id, edits } => {
                    if self.format_request == Some(id) {
                        self.format_request = None;
                        self.apply_format(edits);
                    }
                }
                LspUpdate::Rename { id, files } => {
                    if self.rename_request == Some(id) {
                        self.rename_request = None;
                        self.apply_rename(files);
                    }
                }
            }
        }
    }

    fn apply_format(&mut self, edits: Vec<ide_lsp::TextEdit>) {
        if edits.is_empty() {
            self.status = "already formatted".into();
            return;
        }
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let new_text = ide_lsp::apply_text_edits(&file.buffer.text(), &edits);
        file.buffer = ide_editor::TextBuffer::from_str(&new_text);
        file.dirty = true;
        self.status = "formatted".into();
        self.lsp_dirty_at = Some(Instant::now());
    }

    fn apply_rename(&mut self, files: Vec<ide_lsp::FileEdits>) {
        if files.is_empty() {
            self.status = "nothing to rename".into();
            return;
        }
        let changed = self.apply_file_edits(files);
        self.status = format!("renamed {changed} file(s)");
    }

    /// Apply a set of workspace edits across open buffers and files on disk.
    /// Returns how many files were changed on disk (open buffers are counted
    /// separately by the caller's message).
    fn apply_file_edits(&mut self, files: Vec<ide_lsp::FileEdits>) -> usize {
        let mut changed = 0;
        for file in files {
            let Some(path) = crate::lsp::uri_to_path(&file.uri) else {
                continue;
            };
            let key = path_key(&path);
            if let Some(index) = self
                .files
                .iter()
                .position(|open| path_key(&open.path) == key)
            {
                let new_text =
                    ide_lsp::apply_text_edits(&self.files[index].buffer.text(), &file.edits);
                self.files[index].buffer = ide_editor::TextBuffer::from_str(&new_text);
                self.files[index].dirty = true;
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let new_text = ide_lsp::apply_text_edits(&text, &file.edits);
                if std::fs::write(&path, new_text).is_ok() {
                    changed += 1;
                }
            }
            self.lsp_opened.remove(&key);
            self.lsp_synced.remove(&key);
        }
        self.lsp_dirty_at = Some(Instant::now());
        changed
    }

    /// The LSP position for the editor cursor (0-based line/character).
    fn lsp_position(&self) -> ide_lsp::Position {
        ide_lsp::Position {
            line: self.cursor.0.saturating_sub(1) as u32,
            character: self.cursor.1.saturating_sub(1) as u32,
        }
    }

    /// The key spec for an action: the user's override or the built-in default.
    fn binding(&self, action: &str) -> String {
        if let Some(spec) = self.core.config().ui.keybindings.get(action) {
            if !spec.trim().is_empty() {
                return spec.clone();
            }
        }
        default_binding(action).to_string()
    }

    /// Open a location's file and remember the line to jump to.
    fn goto_location(&mut self, location: &ide_lsp::Location) {
        if let Some(path) = crate::lsp::uri_to_path(&location.uri) {
            self.open_file(path);
            self.pending_goto_line = Some(location.range.start.line as usize + 1);
        }
    }

    fn request_hover(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.hover_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.hover(id, &path, self.lsp_position());
        }
    }

    fn request_definition(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.definition_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.definition(id, &path, self.lsp_position());
        }
    }

    fn request_type_definition(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.type_definition_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.type_definition(id, &path, self.lsp_position());
        }
    }

    fn request_implementation(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.implementation_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.implementation(id, &path, self.lsp_position());
        }
    }

    fn request_references(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.references_request = Some(id);
        self.status = "finding references…".into();
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.references(id, &path, self.lsp_position());
        }
    }

    fn request_workspace_symbols(&mut self) {
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.workspace_symbols_request = Some(id);
        let path = self
            .active_file
            .and_then(|active| self.files.get(active))
            .map(|file| file.path.clone());
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.workspace_symbols(id, path.as_deref(), &self.workspace_query);
        }
    }

    fn request_code_actions(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        let position = self.lsp_position();
        let range = ide_lsp::Range {
            start: position,
            end: position,
        };
        let diagnostics: Vec<ide_lsp::Diagnostic> = self
            .diagnostics
            .get(&path_key(&path))
            .map(|entry| entry.items.clone())
            .unwrap_or_default();
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.code_actions_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.code_actions(id, &path, range, &diagnostics);
        }
    }

    fn request_completion(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.completion_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.completion(id, &path, self.lsp_position());
        }
    }

    /// Resolve a completion row's extra detail/documentation lazily, once the
    /// pointer rests on it.
    fn request_completion_resolve(&mut self, index: usize) {
        let Some(item) = self.completion_items.get(index).cloned() else {
            return;
        };
        if item.data.is_none() {
            return;
        }
        let Some(path) = self
            .active_file
            .and_then(|active| self.files.get(active))
            .map(|file| file.path.clone())
        else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.completion_resolve = Some((id, index));
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.resolve_completion(id, index, &path, item);
        }
    }

    fn request_signature(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.signature_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.signature_help(id, &path, self.lsp_position());
        }
    }

    fn request_symbols(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.symbols_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.symbols(id, &path);
        }
    }

    fn request_format(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.format_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.format(id, &path);
        }
    }

    fn request_rename(&mut self, new_name: String) {
        let name = new_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.rename_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.rename(id, &path, self.lsp_position(), &name);
        }
    }

    /// Insert a completion at the cursor.
    fn apply_completion(&mut self, insert: &str) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let caret = char_index(&file.buffer.text(), self.cursor);
        file.buffer.insert(caret, insert);
        file.dirty = true;
        let new_caret = caret + insert.chars().count();
        self.cursor = line_col_from_index(&file.buffer.text(), new_caret);
        self.pending_caret = Some(new_caret);
        self.completion_items.clear();
        self.completion_request = None;
        self.completion_resolve = None;
        self.completion_hovered = None;
        self.lsp_dirty_at = Some(Instant::now());
    }

    /// Floating completion list anchored near the editor.
    fn completion_popup(&mut self, ctx: &egui::Context) {
        if self.completion_items.is_empty() {
            return;
        }
        let Some(rect) = self.editor_rect else {
            return;
        };
        let pos = rect.left_top() + egui::vec2(28.0, 24.0);
        let mut chosen: Option<usize> = None;
        let mut hovered: Option<usize> = None;
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("completion-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_min_width(220.0);
                        ui.set_max_height(260.0);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for (index, item) in self.completion_items.iter().enumerate() {
                                let response = completion_row_detail(
                                    ui,
                                    &item.label,
                                    item.detail.as_deref(),
                                    item.documentation.as_deref(),
                                );
                                if response.hovered() {
                                    hovered = Some(index);
                                }
                                if response.clicked() {
                                    chosen = Some(index);
                                }
                            }
                        });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    dismiss = true;
                }
            });
        // Resolve extra documentation for a row on first hover (servers that mark
        // items with `data` defer it to `completionItem/resolve`).
        if hovered != self.completion_hovered {
            self.completion_hovered = hovered;
            if let Some(index) = hovered {
                self.request_completion_resolve(index);
            }
        }
        if let Some(index) = chosen {
            let insert = self.completion_items[index].insert_text.clone();
            self.apply_completion(&insert);
        }
        if dismiss {
            self.completion_items.clear();
            self.completion_request = None;
            self.completion_resolve = None;
            self.completion_hovered = None;
        }
    }

    /// Floating list of reference locations (Shift+F12).
    fn references_window(&mut self, ctx: &egui::Context) {
        if !self.references_open {
            return;
        }
        let pos = self
            .editor_rect
            .map(|rect| rect.left_top() + egui::vec2(28.0, 24.0))
            .unwrap_or_else(|| egui::pos2(320.0, 160.0));
        let mut chosen: Option<usize> = None;
        let mut close = false;
        egui::Area::new(egui::Id::new("references"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(380.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} references",
                                    self.references.len()
                                ))
                                .strong()
                                .size(12.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icons::icon_button(
                                        ui,
                                        icons::Icon::Close,
                                        16.0,
                                        theme::MUTED,
                                    )
                                    .clicked()
                                    {
                                        close = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for (index, location) in self.references.iter().enumerate() {
                                    if completion_row(ui, &reference_label(location)) {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if let Some(index) = chosen {
            if let Some(location) = self.references.get(index).cloned() {
                self.goto_location(&location);
            }
            self.references_open = false;
        }
        if close {
            self.references_open = false;
        }
    }

    /// Workspace symbol search (Ctrl+T).
    fn workspace_symbols_window(&mut self, ctx: &egui::Context) {
        if !self.workspace_symbols_open {
            return;
        }
        let mut chosen: Option<usize> = None;
        let mut close = false;
        let mut requery = false;
        let width = 460.0_f32;
        let x = (ctx.screen_rect().width() - width) * 0.5;
        egui::Area::new(egui::Id::new("workspace-symbols"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x.max(20.0), 120.0))
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut self.workspace_query)
                                .hint_text("Search symbols across the workspace")
                                .desired_width(f32::INFINITY),
                        );
                        if field.changed() {
                            requery = true;
                        }
                        field.request_focus();
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(360.0)
                            .show(ui, |ui| {
                                for (index, symbol) in self.workspace_symbols.iter().enumerate() {
                                    let label =
                                        format!("{}   ·   line {}", symbol.name, symbol.line + 1);
                                    if completion_row(ui, &label) {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if requery {
            self.request_workspace_symbols();
        }
        if let Some(index) = chosen {
            if let Some(symbol) = self.workspace_symbols.get(index).cloned() {
                if let Some(uri) = symbol.uri.as_deref() {
                    if let Some(path) = crate::lsp::uri_to_path(uri) {
                        self.open_file(path);
                        self.pending_goto_line = Some(symbol.line as usize + 1);
                    }
                }
            }
            self.workspace_symbols_open = false;
        }
        if close {
            self.workspace_symbols_open = false;
        }
    }

    /// Code-action list at the cursor (Ctrl+.).
    fn code_actions_window(&mut self, ctx: &egui::Context) {
        if !self.code_actions_open {
            return;
        }
        let pos = self
            .editor_rect
            .map(|rect| rect.left_top() + egui::vec2(28.0, 24.0))
            .unwrap_or_else(|| egui::pos2(320.0, 160.0));
        let mut chosen: Option<usize> = None;
        let mut close = false;
        egui::Area::new(egui::Id::new("code-actions"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(320.0);
                        ui.label(
                            egui::RichText::new("Code actions")
                                .color(theme::MUTED)
                                .size(11.0),
                        );
                        ui.add_space(2.0);
                        for (index, action) in self.code_actions.iter().enumerate() {
                            if completion_row(ui, &action.title) {
                                chosen = Some(index);
                            }
                        }
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if let Some(index) = chosen {
            let files = self
                .code_actions
                .get(index)
                .map(|action| (action.title.clone(), action.files.clone()))
                .unwrap_or_default();
            let changed = self.apply_file_edits(files.1);
            self.status = format!("applied “{}” ({changed} file(s))", files.0);
            self.code_actions_open = false;
            self.code_actions.clear();
            self.collect_changes();
        }
        if close {
            self.code_actions_open = false;
        }
    }

    /// Recompute in-file matches for the active file from the current query,
    /// preserving or resetting the current match.
    fn recompute_find(&mut self) {
        let Some(index) = self.active_file else {
            self.find_matches.clear();
            self.find_index = 0;
            return;
        };
        let query = self.find_query.clone();
        let matches = find_matches(&self.files[index].buffer.text(), &query, false);
        let query_changed = query != self.find_last_query;
        self.find_matches = matches;
        if query_changed {
            self.find_last_query = query;
            let caret = char_index(&self.files[index].buffer.text(), self.cursor);
            self.find_index = self
                .find_matches
                .iter()
                .position(|&(start, _)| start >= caret)
                .unwrap_or(0);
            self.select_current_match();
        } else if self.find_index >= self.find_matches.len() {
            self.find_index = self.find_matches.len().saturating_sub(1);
        }
    }

    fn select_current_match(&mut self) {
        if let Some(&(start, end)) = self.find_matches.get(self.find_index) {
            self.pending_selection = Some((start, end));
        }
    }

    fn find_next(&mut self) {
        if self.find_matches.is_empty() {
            return;
        }
        self.find_index = (self.find_index + 1) % self.find_matches.len();
        self.select_current_match();
    }

    fn find_prev(&mut self) {
        if self.find_matches.is_empty() {
            return;
        }
        let len = self.find_matches.len();
        self.find_index = (self.find_index + len - 1) % len;
        self.select_current_match();
    }

    /// Replace the current match with the replace text and advance.
    fn replace_current(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(&(start, end)) = self.find_matches.get(self.find_index) else {
            return;
        };
        let with = self.find_replace.clone();
        self.files[index].buffer.replace(start, end, &with);
        self.files[index].dirty = true;
        self.lsp_dirty_at = Some(Instant::now());
        // The text changed under the matches; recompute and advance.
        self.find_last_query.clear();
        let total = self.find_matches.len();
        self.recompute_find();
        if !self.find_matches.is_empty() && total > 1 {
            self.find_next();
        }
    }

    /// Replace every match in the active file.
    fn replace_all(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        if self.find_matches.is_empty() || self.find_query.is_empty() {
            return;
        }
        let with = self.find_replace.clone();
        let matches = self.find_matches.clone();
        {
            let buffer = &mut self.files[index].buffer;
            for &(start, end) in matches.iter().rev() {
                buffer.replace(start, end, &with);
            }
        }
        self.files[index].dirty = true;
        self.lsp_dirty_at = Some(Instant::now());
        self.find_last_query.clear();
        self.recompute_find();
    }

    /// The floating find/replace bar, anchored to the editor's top-right.
    fn find_bar(&mut self, ctx: &egui::Context) {
        if !self.find_open {
            return;
        }
        let anchor = self
            .editor_rect
            .map(|rect| rect.right_top())
            .unwrap_or_else(|| egui::pos2(900.0, 60.0));
        let pos = egui::pos2(anchor.x - 372.0, anchor.y + 8.0);
        let mut close = false;
        let mut next = false;
        let mut prev = false;
        let mut replace_one = false;
        let mut replace_every = false;
        let total = self.find_matches.len();
        let current = self.find_index;
        egui::Area::new(egui::Id::new("find-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(340.0);
                        ui.horizontal(|ui| {
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut self.find_query)
                                    .desired_width(150.0)
                                    .hint_text("Find"),
                            );
                            if self.find_request_focus {
                                field.request_focus();
                                self.find_request_focus = false;
                            }
                            let label = if total == 0 {
                                "0/0".to_string()
                            } else {
                                format!("{}/{}", current + 1, total)
                            };
                            ui.label(egui::RichText::new(label).color(theme::MUTED).size(11.5));
                            if ui
                                .small_button("◀")
                                .on_hover_text("Previous (Shift+Enter)")
                                .clicked()
                            {
                                prev = true;
                            }
                            if ui.small_button("▶").on_hover_text("Next (Enter)").clicked() {
                                next = true;
                            }
                            if ui.small_button("✕").clicked() {
                                close = true;
                            }
                        });
                        if self.find_replace_open {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.find_replace)
                                        .desired_width(150.0)
                                        .hint_text("Replace"),
                                );
                                if theme::ghost_button(ui, "Replace").clicked() {
                                    replace_one = true;
                                }
                                if theme::ghost_button(ui, "All").clicked() {
                                    replace_every = true;
                                }
                            });
                        }
                    });
            });
        if next {
            self.find_next();
        }
        if prev {
            self.find_prev();
        }
        if replace_one {
            self.replace_current();
        }
        if replace_every {
            self.replace_all();
        }
        if close {
            self.find_open = false;
        }
    }

    fn open_file(&mut self, path: PathBuf) {
        // Opening a file is a user action: the editor owns the centre, and the
        // explorer comes forward on the right so the tree is visible.
        self.show_home = false;
        self.focus_explorer();
        self.reveal_path(&path);
        if let Some(index) = self.files.iter().position(|file| file.path == path) {
            self.active_file = Some(index);
            self.status = format!("switched to {}", path.display());
            self.persist_open_files();
            return;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                self.files.push(OpenFile {
                    path: path.clone(),
                    buffer: ide_editor::TextBuffer::from_str(&text),
                    dirty: false,
                });
                self.active_file = Some(self.files.len() - 1);
                self.lsp_open_active(self.files.len() - 1);
                self.status = format!("opened {}", path.display());
                self.persist_open_files();
            }
            Err(err) => self.report_error(format!("open failed: {err}")),
        }
    }

    /// Remember the currently-open files (and the active one) so the next launch
    /// can restore the workspace.
    fn persist_open_files(&mut self) {
        if self.restoring_open_files {
            return;
        }
        let paths: Vec<PathBuf> = self.files.iter().map(|file| file.path.clone()).collect();
        let active = self
            .active_file
            .and_then(|index| self.files.get(index))
            .map(|file| file.path.clone());
        let ui = &mut self.core.config_mut().ui;
        if ui.open_files != paths || ui.active_file != active {
            ui.open_files = paths;
            ui.active_file = active;
            self.save_config();
        }
    }

    /// Record the active editor's scroll offset so it can be restored next time.
    fn flush_scroll(&mut self) {
        let Some(key) = self.active_scroll_key.clone() else {
            return;
        };
        let y = self.active_scroll_y;
        let changed = {
            let map = &mut self.core.config_mut().ui.file_scroll;
            match map.get(&key) {
                Some(existing) if (existing - y).abs() < 0.5 => false,
                _ => {
                    map.insert(key, y);
                    true
                }
            }
        };
        if changed {
            self.save_config();
        }
    }

    /// Reopen the files that were open at the last quit (existing text files
    /// only, capped), restoring the active one. Called once at startup.
    fn restore_open_files(&mut self) {
        let saved = self.core.config().ui.open_files.clone();
        let active = self.core.config().ui.active_file.clone();
        let to_open: Vec<PathBuf> = saved
            .into_iter()
            .take(20)
            .filter(|path| path.is_file() && is_text_file(path))
            .collect();
        if to_open.is_empty() {
            return;
        }
        self.restoring_open_files = true;
        for path in to_open {
            // Skip anything already open (e.g. the command-line file).
            if !self.files.iter().any(|file| file.path == path) {
                self.open_file(path);
            }
        }
        self.restoring_open_files = false;
        if let Some(active) = active {
            if let Some(index) = self.files.iter().position(|file| file.path == active) {
                self.active_file = Some(index);
            }
        }
        self.persist_open_files();
    }

    fn save_file(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let path = file.path.clone();
        let result = std::fs::write(&path, file.buffer.text().as_bytes());
        if result.is_ok() {
            file.dirty = false;
        }
        match result {
            Ok(()) => {
                crate::backup::remove(&path);
                self.status = format!("saved {}", path.display());
                self.report_success(format!(
                    "Saved {}",
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string())
                ));
                self.lsp_change_active();
            }
            Err(err) => self.report_error(format!("save failed: {err}")),
        }
    }

    fn close_file(&mut self, index: usize) {
        if index >= self.files.len() {
            return;
        }
        // Don't silently discard unsaved edits: ask first.
        if self.files[index].dirty {
            self.pending_close = Some(index);
            return;
        }
        self.do_close_file(index);
    }

    /// Close a file without prompting (already clean, or the edit was discarded).
    fn do_close_file(&mut self, index: usize) {
        if index >= self.files.len() {
            return;
        }
        // Remember where the active editor was before the file set changes.
        self.flush_scroll();
        if let Some(file) = self.files.get(index) {
            if let Some(lsp) = &self.lsp {
                lsp.close(&file.path);
            }
            let key = path_key(&file.path);
            self.lsp_opened.remove(&key);
            self.lsp_synced.remove(&key);
            crate::backup::remove(&file.path);
        }
        self.files.remove(index);
        self.active_file = if self.files.is_empty() {
            None
        } else {
            Some(index.min(self.files.len() - 1))
        };
        self.persist_open_files();
    }

    /// Whether any open file has unsaved edits.
    fn any_dirty(&self) -> bool {
        self.files.iter().any(|file| file.dirty)
    }

    /// Record an error to surface in the bottom-left pill (and the log).
    fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        tracing::warn!(target: "rush", "{message}");
        self.toast = Some(Toast {
            message,
            born: std::time::Instant::now(),
            sticky: false,
            kind: ToastKind::Error,
        });
    }

    /// A transient success message in the same bottom-left pill as errors.
    fn report_success(&mut self, message: impl Into<String>) {
        self.toast = Some(Toast {
            message: message.into(),
            born: std::time::Instant::now(),
            sticky: false,
            kind: ToastKind::Success,
        });
    }

    fn send(&mut self) {
        let typed = self.input.trim().to_string();
        if typed.is_empty() && self.attachments.is_empty() {
            return;
        }
        if self.provider_id.is_empty() {
            self.report_error("no provider configured");
            return;
        }
        self.model_menu_open = false;
        // Fold text attachments into the text; images become content blocks.
        let text = compose_user_message(&typed, &self.attachments);
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(ContentBlock::Text { text });
        }
        for attachment in &self.attachments {
            if let Some(image) = &attachment.image {
                content.push(ContentBlock::Image {
                    media_type: image.media_type.clone(),
                    data: image.data.clone(),
                });
            }
        }
        self.attachments.clear();
        self.preview = None;
        // Busy but listening: queue the message for after the current turn.
        if self.busy {
            self.queued.push(Message {
                role: Role::User,
                content,
                meta: None,
            });
            self.input.clear();
            self.status = format!("queued · {} waiting", self.queued.len());
            return;
        }
        self.start_turn(content);
    }

    /// Attach the active file's current contents to the next message (capped so
    /// one big file can't blow the context).
    fn attach_active_file(&mut self) {
        let Some(index) = self.active_file else {
            self.report_error("open a file to attach it as context");
            return;
        };
        let Some(file) = self.files.get(index) else {
            return;
        };
        let label = file
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        if self.attachments.iter().any(|item| item.label == label) {
            return;
        }
        let mut text = file.buffer.text();
        if text.chars().count() > MAX_ATTACH_CHARS {
            text = text.chars().take(MAX_ATTACH_CHARS).collect();
            text.push_str("\n… (truncated)");
        }
        self.attachments.push(Attachment {
            label,
            text,
            image: None,
        });
    }

    /// Attach an image file (PNG/JPEG) to the next message.
    fn attach_image_file(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.report_error(format!("could not read image: {err}"));
                return;
            }
        };
        let Some((width, height, rgba)) = decode_image_rgba(&bytes) else {
            self.report_error("could not decode that image (PNG or JPEG)");
            return;
        };
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let media_type = if extension == "jpg" || extension == "jpeg" {
            "image/jpeg"
        } else {
            "image/png"
        };
        let label = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        self.attachments.push(Attachment {
            label: label.clone(),
            text: String::new(),
            image: Some(ImageAttachment {
                label,
                media_type: media_type.to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                width,
                height,
                rgba,
                texture: None,
            }),
        });
    }

    /// If the composer has focus and the clipboard holds an image, attach it
    /// instead of letting the text widget paste nothing.
    fn paste_image_if_available(&mut self, ctx: &egui::Context) {
        let Some(id) = self.composer_input_id else {
            return;
        };
        if !ctx.memory(|memory| memory.has_focus(id)) {
            return;
        }
        let pasting = ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Paste(_)))
        });
        if !pasting {
            return;
        }
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        let Ok(image) = clipboard.get_image() else {
            return;
        };
        let Some(data) = encode_png_base64(image.width, image.height, &image.bytes) else {
            return;
        };
        let label = format!(
            "Image {}",
            self.attachments
                .iter()
                .filter(|attachment| attachment.image.is_some())
                .count()
                + 1
        );
        self.attachments.push(Attachment {
            label: label.clone(),
            text: String::new(),
            image: Some(ImageAttachment {
                label,
                media_type: "image/png".to_string(),
                data,
                width: image.width,
                height: image.height,
                rgba: image.bytes.into_owned(),
                texture: None,
            }),
        });
        // Consume the paste so the text widget does not also receive it.
        ctx.input_mut(|input| {
            input
                .events
                .retain(|event| !matches!(event, egui::Event::Paste(_)));
        });
        self.report_success("Image pasted");
    }

    /// Full-screen, animated image preview for an attachment.
    fn image_preview(&mut self, ctx: &egui::Context) {
        let Some(attachment) = self.preview.as_mut() else {
            return;
        };
        let label = attachment.label.clone();
        let texture = attachment.texture(ctx).cloned();
        let Some(texture) = texture else {
            return;
        };
        let t = ctx.animate_bool_with_time(egui::Id::new("image-preview-open"), true, 0.18);
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
        let screen = ctx.screen_rect();
        let max = screen.size() * 0.78;
        let aspect = texture.size()[0] as f32 / texture.size()[1].max(1) as f32;
        let base = if max.x / max.y > aspect {
            egui::vec2(max.y * aspect, max.y)
        } else {
            egui::vec2(max.x, max.x / aspect)
        };
        let size = base * (0.94 + 0.06 * t);
        let mut close = false;
        let mut copy = false;

        // Dim the whole window first; the image Area is created afterwards so it
        // sits on top of this scrim.
        egui::Area::new(egui::Id::new("image-preview-scrim"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let rect = egui::Rect::from_min_size(screen.min, screen.size());
                let response = ui.allocate_rect(rect, egui::Sense::click());
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_black_alpha((180.0 * t) as u8),
                );
                if response.clicked() {
                    close = true;
                }
            });

        egui::Area::new(egui::Id::new("image-preview"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let image_rect = egui::Rect::from_center_size(screen.center(), size);
                // Swallow clicks on the image so the backdrop does not close it.
                ui.allocate_rect(image_rect, egui::Sense::click());
                ui.painter().image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::from_white_alpha((255.0 * t) as u8),
                );
                ui.painter().rect_stroke(
                    image_rect,
                    egui::CornerRadius::same(10),
                    egui::Stroke::new(1.0_f32, theme::BORDER),
                    egui::StrokeKind::Inside,
                );
                let close_rect = egui::Rect::from_min_size(
                    image_rect.right_top() - egui::vec2(34.0, 0.0),
                    egui::vec2(34.0, 34.0),
                );
                let response = ui.put(
                    close_rect,
                    egui::Button::new(egui::RichText::new("×").size(20.0).color(theme::TEXT))
                        .frame(false),
                );
                if response.clicked() {
                    close = true;
                }
                let copy_rect = egui::Rect::from_min_size(
                    egui::pos2(image_rect.center().x - 52.0, image_rect.bottom() + 12.0),
                    egui::vec2(104.0, 28.0),
                );
                let response = ui.put(
                    copy_rect,
                    egui::Button::new(
                        egui::RichText::new("Copy image")
                            .size(12.0)
                            .color(theme::TEXT),
                    )
                    .fill(theme::PANEL_ALT)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8)),
                );
                if response.clicked() {
                    copy = true;
                }
                ui.painter().text(
                    egui::pos2(image_rect.left(), image_rect.top() - 20.0),
                    egui::Align2::LEFT_CENTER,
                    &label,
                    egui::FontId::proportional(12.0),
                    theme::MUTED,
                );
            });

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if copy {
            let copied = self.preview.as_ref().map(|image| {
                arboard::Clipboard::new().and_then(|mut clipboard| {
                    clipboard.set_image(arboard::ImageData {
                        width: image.width,
                        height: image.height,
                        bytes: std::borrow::Cow::Owned(image.rgba.clone()),
                    })
                })
            });
            if let Some(result) = copied {
                match result {
                    Ok(()) => self.report_success("Image copied"),
                    Err(err) => self.report_error(format!("copy failed: {err}")),
                }
            }
        }
        if close {
            self.preview = None;
        }
    }

    /// The agent's input-token budget: the project/global cap (0 = auto) clamped
    /// to the active model's context window minus a reply reserve.
    fn input_budget(&self) -> u64 {
        let configured = self
            .project_settings
            .effective_input_budget(self.core.config().ui.input_budget_tokens);
        self.core
            .config()
            .usable_input_tokens(&self.provider_id, &self.model, configured)
    }

    /// Context-folding policy from Settings → General.
    fn fold_config(&self) -> ide_agent::FoldConfig {
        let prefs = &self.core.config().ui;
        ide_agent::FoldConfig {
            enabled: prefs.fold_context,
            trigger_pct: prefs.fold_trigger_pct as u64,
            target_pct: prefs.fold_target_pct as u64,
            keep_recent_groups: prefs.keep_recent_groups as usize,
        }
    }

    /// The same policy in wire form, for `rushd`.
    fn fold_params(&self) -> ide_server::proto::FoldParams {
        let prefs = &self.core.config().ui;
        ide_server::proto::FoldParams {
            enabled: prefs.fold_context,
            trigger_pct: prefs.fold_trigger_pct as u64,
            target_pct: prefs.fold_target_pct as u64,
            keep_recent_groups: prefs.keep_recent_groups as usize,
        }
    }

    /// Re-run the last turn after an error. The history already ends with the
    /// failed user message, so pop it and hand it back to `start_turn`.
    fn retry_turn(&mut self) {
        if self.busy {
            return;
        }
        let Some(last) = self.chat.last() else {
            return;
        };
        if last.role != Role::User {
            return;
        }
        let content = last.content.clone();
        self.chat.pop();
        self.retry_available = false;
        self.retrying = None;
        self.start_turn(content);
    }

    fn start_turn(&mut self, content: Vec<ContentBlock>) {
        if self.daemon {
            self.start_turn_daemon(content);
            return;
        }
        let root = self.active_project_path();
        let Some(agent) = self.core.agent(&self.provider_id, self.model.clone(), root) else {
            self.report_error(format!("unknown provider `{}`", self.provider_id));
            return;
        };

        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;

        let agent = agent.with_cancel(self.cancel.clone());
        let agent = agent.with_max_tokens(self.effort.max_tokens());
        let agent = agent.with_ledger(self.change_ledger.clone());
        let agent = agent.with_folding(self.fold_config());
        let agent = agent.with_input_budget(self.input_budget());
        let agent = match self.mode {
            AgentMode::Auto => agent.with_mode(PermissionMode::Auto),
            AgentMode::Ask => {
                let (gate, rx) = approval_channel();
                self.approval_rx = Some(rx);
                agent.with_mode(PermissionMode::Ask).with_approvals(gate)
            }
            AgentMode::Plan => agent.with_mode(PermissionMode::Plan),
        };

        self.chat.push(Message {
            role: Role::User,
            content,
            meta: None,
        });
        self.retry_available = false;
        self.retrying = None;
        self.input.clear();
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = format!("running · {} mode", self.mode.label());

        let history = self.chat.clone();
        let (tx, rx) = std::sync::mpsc::channel::<UiMsg>();
        let ui_tx: Sender<UiMsg> = tx;

        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = ui_tx.send(UiMsg::Done(Err(err.to_string())));
                    return;
                }
            };

            runtime.block_on(async move {
                let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
                let forward_tx = ui_tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(event) = event_rx.recv().await {
                        if forward_tx.send(UiMsg::Event(event)).is_err() {
                            break;
                        }
                    }
                });

                let result = agent.run(history, Some(event_tx)).await;
                let _ = forward.await;
                let _ = ui_tx.send(UiMsg::Done(result.map_err(|e| e.to_string())));
            });
        });

        self.rx = Some(rx);
    }

    /// Run a turn in the `rushd` daemon (over the named pipe) and forward its
    /// events to the same `UiMsg` channel the in-process path uses. Enabled by
    /// `RUSH_DAEMON`. Ask-mode approvals round-trip: the daemon surfaces a
    /// pending prompt in `agent_poll`, this thread forwards it to the UI, and the
    /// user's decision goes back as `agent_approve`.
    fn start_turn_daemon(&mut self, content: Vec<ContentBlock>) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.daemon_approval_tx = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;

        self.chat.push(Message {
            role: Role::User,
            content,
            meta: None,
        });
        self.retry_available = false;
        self.retrying = None;
        self.input.clear();
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = format!("running · {} mode · daemon", self.mode.label());

        let history = self.chat.clone();
        let (project, session) = (self.active_project, self.session_id);
        let status = self.status.clone();
        self.drive_daemon_turn(Some(history), project, session, status);
    }

    /// Attach to a turn already running in the daemon (after a GUI restart), so
    /// closing and reopening the window does not lose an in-flight turn.
    fn resume_daemon_turn(&mut self, project: Option<ProjectId>, session: Option<SessionId>) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.approval_rx = None;
        self.pending_approval = None;
        self.daemon_approval_tx = None;
        self.change_ledger.clear();
        self.review.clear();
        self.review_ledger_seen = 0;
        self.streaming.clear();
        self.reasoning.clear();
        self.activity.clear();
        self.turn_usage = TokenUsage::default();
        self.last_estimate = None;
        self.turn_started = Some(Instant::now());
        self.busy = true;
        self.status = "reattached to a running turn".into();
        self.drive_daemon_turn(None, project, session, self.status.clone());
    }

    /// Ask the daemon whether a turn is still running and, if so, attach to it.
    /// Runs once at startup so a restarted GUI picks up an in-flight turn.
    fn reattach_daemon_turn(&mut self) {
        let status = match self.daemon_client.as_mut() {
            Some(client) => match self.rt.block_on(client.agent_status()) {
                Ok(status) => status,
                Err(_) => return,
            },
            None => return,
        };
        if !status.active {
            return;
        }
        let (Some(project), Some(session)) = (status.project_id, status.session_id) else {
            return;
        };

        // Show the history the turn started from (including the user's just-sent
        // message) so the reattached chat is immediately correct.
        if !status.input.is_empty() {
            self.chat = status.input;
        }
        self.active_project = Some(project);
        self.session_id = Some(session);
        self.show_home = false;
        self.show_settings = false;
        self.ensure_open_chat(session);
        tracing::info!(%session, "reattached to a running daemon turn");
        self.resume_daemon_turn(Some(project), Some(session));
    }

    /// Shared driver: either `agent_start`s a new turn (`history` is `Some`) or
    /// attaches to the current one (`history` is `None`), then polls the journal
    /// from `0` so a late client replays the whole turn.
    fn drive_daemon_turn(
        &mut self,
        history: Option<Vec<Message>>,
        project: Option<ProjectId>,
        session: Option<SessionId>,
        status: String,
    ) {
        let provider = self.provider_id.clone();
        let model = self.model.clone();
        let root = self.active_project_path().display().to_string();
        let mode = match self.mode {
            AgentMode::Auto => "auto",
            AgentMode::Ask => "ask",
            AgentMode::Plan => "plan",
        }
        .to_string();

        let cancel = self.cancel.clone();
        let budget = self.input_budget();
        let fold = self.fold_params();
        let (tx, rx) = std::sync::mpsc::channel::<UiMsg>();
        let ui_tx: Sender<UiMsg> = tx;
        let (approval_tx, approval_rx) = std::sync::mpsc::channel::<bool>();
        self.daemon_approval_tx = Some(approval_tx);
        self.status = status;

        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = ui_tx.send(UiMsg::Done(Err(err.to_string())));
                    return;
                }
            };

            runtime.block_on(async move {
                use ide_server::proto::CoreClient;

                let mut client =
                    match CoreClient::connect(ide_server::transport::DEFAULT_PIPE).await {
                        Ok(client) => client,
                        Err(err) => {
                            let _ = ui_tx.send(UiMsg::Done(Err(format!(
                                "daemon not reachable: {err} (start rushd or unset RUSH_DAEMON)"
                            ))));
                            return;
                        }
                    };

                if let Some(history) = history {
                    if let Err(err) = client
                        .agent_start(
                            &provider,
                            &model,
                            &root,
                            &history,
                            Some(&mode),
                            project,
                            session,
                            Some(budget),
                            Some(fold),
                        )
                        .await
                    {
                        let _ = ui_tx.send(UiMsg::Done(Err(err)));
                        return;
                    }
                }

                let mut stopping = false;
                // The prompt last shown to the UI, so each is forwarded once.
                let mut shown: Option<ide_server::turns::ApprovalView> = None;
                // Replay from the start of the journal (reattach) or from where
                // this connection left off; both start at 0 for a fresh turn.
                let mut seq = 0usize;
                loop {
                    if !stopping && cancel.load(Ordering::SeqCst) {
                        stopping = true;
                        let _ = client.agent_stop().await;
                    }
                    match client.agent_poll(seq).await {
                        Ok(poll) => {
                            for event in poll.events {
                                if ui_tx.send(UiMsg::Event(event)).is_err() {
                                    return;
                                }
                            }
                            seq = poll.seq;
                            // Surface a newly blocked tool to the UI.
                            if poll.approval != shown {
                                if let Some(view) = &poll.approval {
                                    if ui_tx.send(UiMsg::Approval(view.clone())).is_err() {
                                        return;
                                    }
                                }
                                shown = poll.approval.clone();
                            }
                            // Carry the user's decision back to the daemon.
                            if let Ok(decision) = approval_rx.try_recv() {
                                if client.agent_approve(decision).await.is_err() {
                                    return;
                                }
                            }
                            if poll.done {
                                let result = match poll.messages {
                                    Some(Ok(messages)) => Ok(messages),
                                    Some(Err(err)) => Err(err),
                                    None => Err("daemon turn ended without a result".into()),
                                };
                                let _ = ui_tx.send(UiMsg::Done(result));
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = ui_tx.send(UiMsg::Done(Err(err)));
                            return;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            });
        });

        self.rx = Some(rx);
    }

    fn stop_agent(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        // Unblock a tool that is waiting on approval so the stop takes effect.
        if let Some(pending) = self.pending_approval.take() {
            pending.responder.send(false);
        }
        self.status = "stopping…".into();
    }

    fn poll_agent(&mut self) {
        let messages: Vec<UiMsg> = match &self.rx {
            Some(rx) => {
                let mut out = Vec::new();
                while let Ok(msg) = rx.try_recv() {
                    out.push(msg);
                }
                out
            }
            None => return,
        };

        for msg in messages {
            match msg {
                UiMsg::Event(event) => match event {
                    AgentEvent::TextDelta(delta) => self.streaming.push_str(&delta),
                    AgentEvent::ReasoningDelta(delta) => self.reasoning.push_str(&delta),
                    AgentEvent::ToolCall { id, name, input } => {
                        if name == "todo_write" {
                            if let Ok(todos) = ide_agent::parse_todos(&input) {
                                self.plan = todos;
                            }
                        }
                        let (verb, target) = describe_tool(&name, &input);
                        self.activity.push(Activity {
                            id,
                            verb,
                            target,
                            done: None,
                        });
                    }
                    AgentEvent::ToolResult { id, is_error, .. } => {
                        if let Some(row) = self.activity.iter_mut().find(|row| row.id == id) {
                            row.done = Some(!is_error);
                        }
                    }
                    AgentEvent::Restart { reason } => {
                        self.streaming.clear();
                        self.reasoning.clear();
                        self.activity.clear();
                        self.status = format!("rotating key: {reason}");
                        self.retrying = Some(reason);
                    }
                    AgentEvent::Usage(usage) => {
                        self.turn_usage.input_tokens += usage.input_tokens;
                        self.turn_usage.output_tokens += usage.output_tokens;
                        self.turn_usage.cache_read_tokens += usage.cache_read_tokens;
                        self.turn_usage.cache_write_tokens += usage.cache_write_tokens;
                        // Each `Usage` is one request; the latest one is the
                        // context the model is currently holding.
                        if usage.input_tokens > 0 {
                            self.context_used = usage.input_tokens;
                        }
                    }
                    AgentEvent::Estimate(estimate) => {
                        self.last_estimate = Some(estimate);
                    }
                    AgentEvent::TurnDone => {}
                    AgentEvent::Error(err) => self.report_error(format!("agent error: {err}")),
                },
                UiMsg::Approval(view) => {
                    if self.pending_approval.is_none() {
                        if let Some(tx) = self.daemon_approval_tx.clone() {
                            self.status = format!("approval needed: {}", view.tool);
                            self.pending_approval = Some(PendingApproval {
                                tool: view.tool,
                                path: view.path,
                                preview: view.preview,
                                responder: ApprovalSink::Daemon(tx),
                            });
                        }
                    }
                }
                UiMsg::Done(result) => {
                    self.busy = false;
                    self.rx = None;
                    self.approval_rx = None;
                    self.daemon_approval_tx = None;
                    self.streaming.clear();
                    self.reasoning.clear();
                    self.activity.clear();
                    self.turn_started = None;
                    self.last_usage = Some(self.turn_usage);
                    // Fold this turn's usage into the running cost estimate.
                    if let Some((price_in, price_out)) = self
                        .core
                        .config()
                        .model_price(&self.provider_id, &self.model)
                    {
                        self.session_cost += self.turn_usage.input_tokens as f64 * price_in
                            + self.turn_usage.output_tokens as f64 * price_out;
                    }

                    let stopped = matches!(&result, Err(err) if err.contains("stopped"));
                    self.retrying = None;
                    self.retry_available = !stopped && result.is_err();
                    if let Err(err) = &result {
                        if !stopped {
                            self.last_turn_error = Some(err.clone());
                        }
                    }

                    match result {
                        Ok(messages) => {
                            self.chat = messages;
                            if let (Some(project), Some(session)) =
                                (self.active_project, self.session_id)
                            {
                                if let Err(err) =
                                    self.persist_messages(project, session, self.chat.clone())
                                {
                                    self.report_error(format!("session save failed: {err}"));
                                }
                            }
                            self.refresh_git();
                            self.collect_changes();
                            if !stopped {
                                self.status = "ready".into();
                            }
                        }
                        Err(err) => {
                            if stopped {
                                self.status = "stopped".into();
                            } else {
                                self.report_error(format!("error: {err}"));
                            }
                        }
                    }

                    if !self.queued.is_empty() {
                        let next = self.queued.remove(0);
                        self.start_turn(next.content);
                    }
                }
            }
        }
    }

    fn poll_mcp(&mut self) {
        let received = match &self.mcp_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        let Some(result) = received else {
            return;
        };

        self.mcp_rx = None;
        self.core.install_mcp(result.direct, result.discovery);
        let tools = self.core.tool_count();
        if result.errors.is_empty() {
            self.status = format!("mcp connected — {tools} tools available");
        } else {
            let failed = result
                .errors
                .iter()
                .map(|(server, _)| server.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            self.report_error(format!("mcp partial ({tools} tools); failed: {failed}"));
            for (server, err) in &result.errors {
                tracing::warn!(server = %server, error = %err, "mcp server failed");
            }
        }
    }

    fn poll_approval(&mut self) {
        if self.pending_approval.is_some() {
            return;
        }
        let received = match &self.approval_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(request) = received {
            self.status = format!("approval needed: {}", request.tool);
            self.pending_approval = Some(PendingApproval {
                tool: request.tool,
                path: request.path,
                preview: request.preview,
                responder: ApprovalSink::Local(request.responder),
            });
        }
    }

    fn approval_window(&mut self, ctx: &egui::Context) {
        let Some(request) = self.pending_approval.as_ref() else {
            return;
        };

        let (tier, tier_color) = approval_tier(&request.tool);
        let destructive = tier == "Destructive";
        let tool = request.tool.clone();
        let allow_prefix = request.path.as_deref().map(path_prefix);
        let mut decision: Option<bool> = None;
        let mut allow_tool = false;
        let mut allow_path = false;

        let _close = modal(ctx, "approval", "Approval needed", 640.0, |ui| {
            egui::Frame::NONE
                .fill(if destructive {
                    egui::Color32::from_rgb(46, 22, 26)
                } else {
                    theme::PANEL_ALT
                })
                .corner_radius(egui::CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tier.to_string())
                                .strong()
                                .color(tier_color)
                                .size(12.0),
                        );
                        ui.label(egui::RichText::new(&request.tool).strong().size(13.0));
                        if let Some(path) = &request.path {
                            ui.label(egui::RichText::new(path).color(theme::MUTED).size(11.5));
                        }
                    });
                });

            ui.add_space(6.0);
            if destructive {
                ui.label(
                    egui::RichText::new("This action may not be reversible.")
                        .color(theme::DANGER)
                        .size(11.5),
                );
                ui.add_space(4.0);
            }

            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(request.preview.as_str())
                            .monospace()
                            .size(11.5),
                    );
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Approve").clicked() {
                    decision = Some(true);
                }
                if theme::ghost_button(ui, "Deny").clicked() {
                    decision = Some(false);
                }
                if ui
                    .small_button("Always allow this tool")
                    .on_hover_text(format!("Never ask again for `{tool}`"))
                    .clicked()
                {
                    allow_tool = true;
                    decision = Some(true);
                }
                if let Some(prefix) = &allow_prefix {
                    if ui
                        .small_button("Always allow here")
                        .on_hover_text(format!("Never ask again for `{tool}` under `{prefix}`"))
                        .clicked()
                    {
                        allow_path = true;
                        decision = Some(true);
                    }
                }
            });
        });

        if let Some(approved) = decision {
            if allow_tool {
                {
                    let list = &mut self.core.config_mut().allowed_tools;
                    if !list.iter().any(|name| name == &tool) {
                        list.push(tool.clone());
                    }
                }
            }
            if allow_path {
                if let Some(prefix) = &allow_prefix {
                    let entry = format!("{tool}:{prefix}");
                    let list = &mut self.core.config_mut().allowed_paths;
                    if !list.iter().any(|existing| existing == &entry) {
                        list.push(entry);
                    }
                }
            }
            if allow_tool || allow_path {
                self.save_config();
            }
            if let Some(request) = self.pending_approval.take() {
                request.responder.send(approved);
            }
            self.status = match (approved, allow_tool, allow_path) {
                (true, true, _) => format!("approved · always allow {tool}"),
                (true, false, true) => {
                    format!("approved · always allow {tool} here")
                }
                (true, false, false) => "approved".into(),
                (false, _, _) => "denied".into(),
            };
        }
    }

    fn refresh_git(&mut self) {
        // `git status` spawns processes; running it inline froze the UI on large
        // repos (and on every Home project click). Do it on a worker thread.
        let root = self.active_project_path();
        let (tx, rx) = std::sync::mpsc::channel();
        self.git_refresh_rx = Some(rx);
        std::thread::spawn(move || {
            let git = ide_vcs::status(&root).ok();
            let remote = if git.is_some() {
                ide_vcs::remote_url(&root).ok().flatten()
            } else {
                None
            };
            let _ = tx.send(GitSnapshot { root, git, remote });
        });
    }

    /// Apply a finished background git refresh (ignoring a stale project root).
    fn poll_git(&mut self) {
        let Some(rx) = &self.git_refresh_rx else {
            return;
        };
        let received = match rx.try_recv() {
            Ok(snapshot) => Some(snapshot),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        self.git_refresh_rx = None;
        if let Some(snapshot) = received {
            if path_key(&snapshot.root) == path_key(&self.active_project_path()) {
                self.git = snapshot.git;
                self.git_remote = snapshot.remote;
            }
        }
    }

    fn github_consent(&self) -> bool {
        self.core.config().ui.github_consent
    }

    /// Record the user's permission to use their `gh` login / git credentials.
    fn set_github_consent(&mut self, allowed: bool) {
        let ui = &mut self.core.config_mut().ui;
        ui.github_consent = allowed;
        ui.github_consent_denied = !allowed;
        self.github_login = None;
        self.github_checked = false;
        self.github_check_rx = None;
        self.save_config();
    }

    /// Ask `gh` who is signed in, off the UI thread. Only runs with consent.
    fn ensure_github_login(&mut self) {
        if !self.github_consent()
            || self.github_checked
            || self.github_check_rx.is_some()
            || self.git_remote.as_deref().and_then(github_base).is_none()
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let login = background_command("gh")
                .args(["api", "user", "--jq", ".login"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .filter(|login| !login.is_empty());
            let _ = tx.send(login);
        });
        self.github_check_rx = Some(rx);
    }

    fn poll_github_login(&mut self) {
        let result = match &self.github_check_rx {
            Some(rx) => match rx.try_recv() {
                Ok(value) => Some(value),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
            },
            None => return,
        };
        self.github_check_rx = None;
        self.github_checked = true;
        self.github_login = result.flatten();
    }

    /// Open a GitHub URL. With consent, let `gh` open the repo using the user's
    /// existing login; otherwise use the plain browser.
    fn open_github(&self, url: &str) {
        if self.github_consent() {
            if let Some(repo) = url.strip_prefix("https://github.com/") {
                let spawned = background_command("gh")
                    .args(["repo", "view", repo, "--web"])
                    .current_dir(self.active_project_path())
                    .spawn();
                if spawned.is_ok() {
                    return;
                }
            }
        }
        open_url(url);
    }

    fn select_git_file(&mut self, path: &str) {
        let root = self.active_project_path();
        let mut text = ide_vcs::diff(&root, path).unwrap_or_default();
        if text.trim().is_empty() {
            text = ide_vcs::diff_staged(&root, path).unwrap_or_default();
        }
        if text.trim().is_empty() {
            if let Ok(content) = std::fs::read_to_string(root.join(path)) {
                text = format!("(untracked) {path}\n\n{content}");
            }
        }
        self.git_selected = Some(path.to_string());
        self.git_diff = Some((path.to_string(), text));
    }

    fn stage_selected(&mut self) {
        if let Some(path) = self.git_selected.clone() {
            let root = self.active_project_path();
            if let Err(err) = ide_vcs::stage(&root, &path) {
                self.report_error(format!("stage failed: {err}"));
            }
            self.refresh_git();
        }
    }

    fn unstage_selected(&mut self) {
        if let Some(path) = self.git_selected.clone() {
            let root = self.active_project_path();
            if let Err(err) = ide_vcs::unstage(&root, &path) {
                self.report_error(format!("unstage failed: {err}"));
            }
            self.refresh_git();
        }
    }

    fn commit_git(&mut self) {
        let message = self.git_message.trim().to_string();
        if message.is_empty() {
            self.report_error("commit message required");
            return;
        }
        let root = self.active_project_path();
        match ide_vcs::commit(&root, &message) {
            Ok(_) => {
                self.git_message.clear();
                self.status = "committed".into();
                self.refresh_git();
            }
            Err(err) => self.report_error(format!("commit failed: {err}")),
        }
    }

    /// Turn this turn's change ledger into reviewable hunks.
    /// Restore every file the agent edited this turn to its pre-turn state
    /// (from the change ledger) and refresh the UI.
    fn revert_agent_changes(&mut self) {
        let changes = self.change_ledger.snapshot();
        if changes.is_empty() {
            self.status = "nothing to revert".into();
            return;
        }
        let mut reverted = 0;
        for change in &changes {
            let result = match &change.before {
                Some(text) => std::fs::write(&change.path, text.as_bytes()),
                None => std::fs::remove_file(&change.path),
            };
            if result.is_ok() {
                reverted += 1;
            }
            let key = path_key(&change.path);
            if let Some(index) = self
                .files
                .iter()
                .position(|file| path_key(&file.path) == key)
            {
                match &change.before {
                    Some(text) => {
                        self.files[index].buffer = ide_editor::TextBuffer::from_str(text);
                        self.files[index].dirty = false;
                    }
                    None => self.do_close_file(index),
                }
            }
        }
        self.change_ledger.clear();
        self.review.clear();
        self.refresh_git();
        self.status = format!("reverted {reverted} file(s)");
        self.report_success(format!("Reverted {reverted} file(s)"));
    }

    /// Write the current session to a file the user picks (Markdown or JSON).
    fn export_session(&mut self, markdown: bool) {
        let Some(session) = self.current_session_for_export() else {
            self.report_error("no active session to export");
            return;
        };
        let stem = sanitize_filename(&session.title);
        let (contents, default_name, filter_name, extensions) = if markdown {
            (
                session_markdown(&session),
                format!("{stem}.md"),
                "Markdown",
                vec!["md"],
            )
        } else {
            (
                serde_json::to_string_pretty(&session).unwrap_or_default(),
                format!("{stem}.json"),
                "JSON",
                vec!["json"],
            )
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter(filter_name, &extensions)
            .save_file()
        else {
            return; // cancelled
        };
        match std::fs::write(&path, contents) {
            Ok(()) => {
                self.status = format!("exported {}", path.display());
                self.report_success("Session exported");
            }
            Err(err) => self.report_error(format!("export failed: {err}")),
        }
    }

    /// The active session with its live transcript (not just the persisted one).
    fn current_session_for_export(&mut self) -> Option<ide_core::Session> {
        let project = self.active_project?;
        let session_id = self.session_id?;
        let mut session = self
            .project_sessions(project)
            .into_iter()
            .find(|session| session.id == session_id)?;
        session.messages = self.chat.clone();
        Some(session)
    }

    /// Write the whole config to a JSON file the user picks.
    fn export_config(&mut self) {
        let json = match serde_json::to_string_pretty(self.core.config()) {
            Ok(json) => json,
            Err(err) => {
                self.report_error(format!("config export failed: {err}"));
                return;
            }
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("rush-config.json")
            .add_filter("JSON", &["json"])
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, json) {
            Ok(()) => {
                self.status = format!("exported config to {}", path.display());
                self.report_success("Config exported");
            }
            Err(err) => self.report_error(format!("config export failed: {err}")),
        }
    }

    /// Read a config JSON the user picks and apply it.
    fn import_config(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON", &["json"])
            .pick_file()
        else {
            return;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                self.report_error(format!("config import failed: {err}"));
                return;
            }
        };
        match parse_imported_config(&text) {
            Ok(config) => {
                self.core.apply_config(config);
                let prefs = self.core.config().ui.clone();
                self.mode = AgentMode::from_key(&prefs.default_mode);
                self.show_extras = prefs.show_side_panel;
                self.reduce_motion = prefs.reduce_motion;
                self.save_config();
                self.status = format!("imported config from {}", path.display());
                self.report_success("Config imported");
            }
            Err(err) => self.report_error(format!("config import failed: {err}")),
        }
    }

    /// Add an extra workspace root to the active project (multi-root), persisted
    /// in `.rush/settings.json`.
    fn add_workspace_folder(&mut self) {
        if self.active_project.is_none() {
            self.report_error("open a project first");
            return;
        }
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        if self
            .project_settings
            .extra_roots
            .iter()
            .any(|root| root == &folder)
        {
            return;
        }
        self.project_settings.extra_roots.push(folder.clone());
        let root = self.active_project_path();
        match self.project_settings.save(&root) {
            Ok(()) => self.status = format!("added {} to the workspace", folder.display()),
            Err(err) => self.report_error(format!("could not save project settings: {err}")),
        }
        // Rebuild the LSP manager so the new root gets its own servers lazily.
        self.ensure_lsp();
    }

    /// Open the bundled sample project (repo `examples/sample-project` or a copy
    /// next to the executable).
    fn open_sample_project(&mut self) {
        let Some(dir) = sample_project_dir() else {
            self.report_error("sample project not found");
            return;
        };
        self.open_project_at(dir, true);
        let lib = self.active_project_path().join("src/lib.rs");
        self.open_file(lib);
    }

    /// Add the active file's name (or its folder's name) to the project's
    /// `ignore` list, so the explorer, palette file search and find-in-files skip
    /// it. Persists to `<root>/.rush/settings.json`.
    fn ignore_active(&mut self, folder: bool) {
        if self.active_project.is_none() {
            self.report_error("open a project first");
            return;
        }
        let Some(path) = self
            .active_file
            .and_then(|index| self.files.get(index))
            .map(|file| file.path.clone())
        else {
            self.report_error("no active file");
            return;
        };
        let name = if folder {
            path.parent().and_then(|parent| parent.file_name())
        } else {
            path.file_name()
        }
        .map(|name| name.to_string_lossy().into_owned());
        let Some(name) = name else {
            self.report_error("cannot ignore this path");
            return;
        };
        if !self
            .project_settings
            .ignore
            .iter()
            .any(|rule| rule.eq_ignore_ascii_case(&name))
        {
            self.project_settings.ignore.push(name.clone());
        }
        let root = self.active_project_path();
        match self.project_settings.save(&root) {
            Ok(()) => self.status = format!("ignoring \"{name}\""),
            Err(err) => self.report_error(format!("could not save project settings: {err}")),
        }
    }

    /// Build reviewable hunks from the agent's change ledger. Used both when a
    /// turn ends and live by the Diff tab (so pre-approval changes show up).
    fn review_from_ledger(&self) -> Vec<ReviewFile> {
        let changes = self.change_ledger.snapshot();
        if changes.is_empty() {
            return Vec::new();
        }
        let root = self.active_project_path();
        let mut review = Vec::new();
        for change in changes {
            let after = std::fs::read_to_string(&change.path).unwrap_or_default();
            // Skip files the agent touched but left unchanged.
            if change.before.as_deref() == Some(after.as_str()) {
                continue;
            }
            let before = change.before.clone().unwrap_or_default();
            let hunks = diff_hunks(&before, &after);
            if hunks.is_empty() {
                continue;
            }
            let display = change
                .path
                .strip_prefix(&root)
                .unwrap_or(&change.path)
                .display()
                .to_string()
                .replace('\\', "/");
            review.push(ReviewFile {
                path: change.path.clone(),
                display,
                before: change.before.clone(),
                accepted: vec![true; hunks.len()],
                hunks,
                captured: after,
            });
        }
        review
    }

    fn collect_changes(&mut self) {
        let review = self.review_from_ledger();
        if review.is_empty() {
            return;
        }
        self.review = review;
        self.show_review = true;
        self.reload_changed();
        let (added, removed) = self.review_totals();
        self.status = format!(
            "{} file(s) changed · +{added} −{removed}",
            self.review.len()
        );
    }

    fn review_totals(&self) -> (usize, usize) {
        (
            self.review.iter().map(ReviewFile::added).sum(),
            self.review.iter().map(ReviewFile::removed).sum(),
        )
    }

    /// Refresh any open tab whose file the agent just edited.
    fn reload_changed(&mut self) {
        let files = &mut self.files;
        let review = &self.review;
        for file in files.iter_mut() {
            if let Some(entry) = review.iter().find(|entry| entry.path == file.path) {
                file.buffer = ide_editor::TextBuffer::from_str(&entry.current());
                file.dirty = false;
            }
        }
    }

    /// Write a review entry's accepted set back to disk and refresh its tab.
    /// Uses the atomic applier so an external edit is detected instead of
    /// silently clobbered.
    fn write_review_file(&mut self, index: usize) {
        let Some(entry) = self.review.get(index) else {
            return;
        };
        let content = entry.current();
        let path = entry.path.clone();
        let display = entry.display.clone();
        let write = crate::review_apply::PendingWrite {
            existed: path.exists(),
            expected: entry.captured.clone(),
            desired: content.clone(),
            path: path.clone(),
        };
        match crate::review_apply::apply_many(&[write]) {
            Ok(_) => {}
            Err(err) if !err.conflicts.is_empty() => {
                self.report_error(format!(
                    "{display} changed on disk since review — reopen Review to refresh"
                ));
                return;
            }
            Err(err) => {
                let reason = err
                    .write_error
                    .map(|(_, error)| error.to_string())
                    .unwrap_or_default();
                self.report_error(format!("write failed: {reason}"));
                return;
            }
        }
        if let Some(entry) = self.review.get_mut(index) {
            entry.captured = content.clone();
        }
        for file in &mut self.files {
            if file.path == path {
                file.buffer = ide_editor::TextBuffer::from_str(&content);
                file.dirty = false;
            }
        }
        self.refresh_git();
    }

    /// Write every review file in one atomic operation: preflight for conflicts,
    /// then apply all, rolling back on a write failure.
    fn review_apply_all(&mut self) {
        if self.review.is_empty() {
            return;
        }
        let writes: Vec<crate::review_apply::PendingWrite> = self
            .review
            .iter()
            .map(|entry| crate::review_apply::PendingWrite {
                existed: entry.path.exists(),
                expected: entry.captured.clone(),
                desired: entry.current(),
                path: entry.path.clone(),
            })
            .collect();
        match crate::review_apply::apply_many(&writes) {
            Ok(outcome) => {
                for entry in &mut self.review {
                    let content = entry.current();
                    entry.captured = content;
                }
                self.reload_changed();
                self.refresh_git();
                self.status = format!("applied {} file(s)", outcome.written);
            }
            Err(err) if !err.conflicts.is_empty() => {
                let names: Vec<String> = err
                    .conflicts
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                self.report_error(format!(
                    "apply blocked — changed on disk: {}",
                    names.join(", ")
                ));
            }
            Err(err) => {
                let reason = err
                    .write_error
                    .map(|(_, error)| error.to_string())
                    .unwrap_or_default();
                self.report_error(format!("apply failed: {reason}"));
            }
        }
    }

    fn review_toggle_hunk(&mut self, file: usize, hunk: usize) {
        if let Some(entry) = self.review.get_mut(file) {
            if let Some(keep) = entry.accepted.get_mut(hunk) {
                *keep = !*keep;
            }
        }
        self.write_review_file(file);
        let (added, removed) = self.review_totals();
        self.status = format!("review · +{added} −{removed}");
    }

    fn review_keep_file(&mut self, index: usize) {
        if index < self.review.len() {
            let entry = self.review.remove(index);
            self.status = format!("kept {}", entry.display);
        }
        if self.review.is_empty() {
            self.show_review = false;
        }
        self.refresh_git();
    }

    fn review_revert_file(&mut self, index: usize) {
        if let Some(entry) = self.review.get_mut(index) {
            entry.accepted.fill(false);
        }
        self.write_review_file(index);
        if let Some(entry) = self.review.get(index) {
            self.status = format!("reverted {}", entry.display);
        }
    }

    fn review_window(&mut self, ctx: &egui::Context) {
        if !self.show_review || self.review.is_empty() {
            return;
        }
        let close = modal(ctx, "review", "Review changes", 900.0, |ui| {
            self.review_body(ui);
        });
        if close {
            self.show_review = false;
        }
    }

    /// The review content, shared by the modal and the Review tab.
    /// A permission row for using the signed-in `gh` CLI. Shown in Diff (and the
    /// Browser tab) before any credential-backed GitHub action.
    fn github_access_row(&mut self, ui: &mut egui::Ui) {
        if self.git_remote.as_deref().and_then(github_base).is_none() {
            return;
        }
        if self.github_consent() {
            let (text, color) = if let Some(login) = &self.github_login {
                (
                    format!("Using your GitHub CLI login · @{login}"),
                    theme::SYN_STRING,
                )
            } else if self.github_checked {
                (
                    "GitHub CLI unavailable or not signed in — run `gh auth login`".to_string(),
                    theme::MUTED,
                )
            } else {
                ("Checking your GitHub CLI login…".to_string(), theme::MUTED)
            };
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Dot, 10.0, color);
                ui.label(egui::RichText::new(text).color(theme::MUTED).size(10.5));
            });
            return;
        }
        if self.core.config().ui.github_consent_denied {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("GitHub access is off")
                        .color(theme::MUTED)
                        .size(10.5),
                );
                if theme::ghost_button(ui, "Allow").clicked() {
                    self.set_github_consent(true);
                }
            });
            return;
        }
        theme::card(theme::PANEL_ALT).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                egui::RichText::new("Use your GitHub login?")
                    .strong()
                    .size(12.0),
            );
            ui.label(
                egui::RichText::new(
                    "Rush can use the `gh` CLI and git credentials you are already \
                     signed in with for this repository. Your login is only used \
                     after you allow it.",
                )
                .color(theme::MUTED)
                .size(10.5),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Allow").clicked() {
                    self.set_github_consent(true);
                }
                if theme::ghost_button(ui, "Not now").clicked() {
                    self.set_github_consent(false);
                }
            });
        });
        ui.add_space(4.0);
    }

    fn review_body(&mut self, ui: &mut egui::Ui) {
        // Show the agent's changes live, before the turn (and its review modal)
        // finishes. The ledger only grows within a turn, so this is cheap.
        if self.change_ledger.len() != self.review_ledger_seen {
            self.review_ledger_seen = self.change_ledger.len();
            let mut built = self.review_from_ledger();
            // Keep per-hunk decisions when the same file is rebuilt.
            for file in &mut built {
                if let Some(old) = self
                    .review
                    .iter()
                    .find(|old| old.path == file.path && old.before == file.before)
                {
                    if old.accepted.len() == file.accepted.len() {
                        file.accepted = old.accepted.clone();
                    }
                }
            }
            if !built.is_empty() {
                self.review = built;
            }
        }
        let github = self.git_remote.as_deref().and_then(github_base);
        let repo = github
            .as_deref()
            .map(|url| url.trim_start_matches("https://github.com/").to_string());
        let branch = self.git.as_ref().and_then(|git| git.branch.clone());

        self.github_access_row(ui);

        if self.review.is_empty() {
            ui.horizontal(|ui| {
                theme::section_label(ui, "Diff");
                if let Some(branch) = &branch {
                    theme::pill(ui, branch, theme::ACCENT, theme::ACCENT_DIM);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(ui, icons::Icon::Refresh, 26.0, theme::MUTED)
                        .on_hover_text("Refresh git status")
                        .clicked()
                    {
                        self.refresh_git();
                    }
                    if let Some(url) = &github {
                        if theme::ghost_button(ui, "GitHub").clicked() {
                            self.open_github(url);
                        }
                    }
                });
            });
            ui.add_space(8.0);
            let message = match repo {
                Some(repo) => format!("No changes to review yet · {repo}"),
                None => "No changes to review yet.".to_string(),
            };
            ui.label(egui::RichText::new(message).color(theme::MUTED).size(12.0));
            return;
        }
        let mut keep_all = false;
        let mut apply_all = false;
        let mut revert_all = false;
        let mut keep_file = None;
        let mut revert_file = None;
        let mut toggle = None;

        let (added, removed) = (
            self.review.iter().map(ReviewFile::added).sum::<usize>(),
            self.review.iter().map(ReviewFile::removed).sum::<usize>(),
        );
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("{} file(s)", self.review.len()))
                    .strong()
                    .size(13.5),
            );
            ui.label(
                egui::RichText::new(format!("+{added}"))
                    .color(theme::SYN_STRING)
                    .size(12.0),
            );
            ui.label(
                egui::RichText::new(format!("-{removed}"))
                    .color(theme::DANGER)
                    .size(12.0),
            );
            if let Some(branch) = &branch {
                theme::pill(ui, branch, theme::ACCENT, theme::ACCENT_DIM);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(url) = &github {
                    if theme::ghost_button(ui, "GitHub").clicked() {
                        self.open_github(url);
                    }
                }
            });
        });
        if let Some(repo) = &repo {
            ui.label(egui::RichText::new(repo).color(theme::MUTED).size(10.5));
        }

        // The actions live in a footer pinned to the bottom of the panel, so the
        // diff list gets the full height above them.
        egui::TopBottomPanel::bottom("review-actions")
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 0,
            }))
            .show_inside(ui, |ui| {
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let label = if self.review_side_by_side {
                        "Unified"
                    } else {
                        "Side by side"
                    };
                    if ui
                        .button(label)
                        .on_hover_text("Toggle between side-by-side and unified")
                        .clicked()
                    {
                        self.review_side_by_side = !self.review_side_by_side;
                    }
                    if theme::ghost_button(ui, "Revert all")
                        .on_hover_text("Discard every change in this review")
                        .clicked()
                    {
                        revert_all = true;
                    }
                    if theme::ghost_button(ui, "Apply all")
                        .on_hover_text("Write every reviewed file (conflict-checked)")
                        .clicked()
                    {
                        apply_all = true;
                    }
                    if ui
                        .button("Keep all")
                        .on_hover_text("Accept every change and clear the review")
                        .clicked()
                    {
                        keep_all = true;
                    }
                });
            });
        ui.add_space(4.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (file_index, file) in self.review.iter().enumerate() {
                    theme::card(theme::PANEL_ALT).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            icons::icon(
                                ui,
                                icons::Icon::for_file(&file.display),
                                14.0,
                                theme::MUTED,
                            );
                            ui.label(egui::RichText::new(&file.display).strong().size(12.5));
                            if file.all_accepted() {
                                icons::icon(ui, icons::Icon::Check, 13.0, theme::SYN_STRING);
                            }
                            ui.label(
                                egui::RichText::new(format!(
                                    "+{} −{}",
                                    file.added(),
                                    file.removed()
                                ))
                                .color(theme::MUTED)
                                .size(11.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Revert file").clicked() {
                                        revert_file = Some(file_index);
                                    }
                                    if ui.small_button("Keep file").clicked() {
                                        keep_file = Some(file_index);
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);

                        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                            let accepted = file.accepted[hunk_index];
                            ui.horizontal(|ui| {
                                let label = if accepted { "Undo" } else { "Keep" };
                                if ui.small_button(label).clicked() {
                                    toggle = Some((file_index, hunk_index));
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "@@ −{} +{}",
                                        hunk.old_len,
                                        hunk.new_lines.len()
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(theme::MUTED),
                                );
                            });
                            let add_tint = egui::Color32::from_rgba_unmultiplied(
                                theme::SYN_STRING.r(),
                                theme::SYN_STRING.g(),
                                theme::SYN_STRING.b(),
                                30,
                            );
                            let del_tint = egui::Color32::from_rgba_unmultiplied(
                                theme::DANGER.r(),
                                theme::DANGER.g(),
                                theme::DANGER.b(),
                                34,
                            );
                            if self.review_side_by_side {
                                let rows = render_hunk_side_by_side(file.base(), hunk, 3);
                                egui::Frame::NONE
                                    .fill(theme::PANEL)
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.columns(2, |cols| {
                                            cols[0].spacing_mut().item_spacing.y = 0.0;
                                            cols[1].spacing_mut().item_spacing.y = 0.0;
                                            for (left, right) in &rows {
                                                let context = left == right;
                                                let (lp, lt, lbg, lc) = match left {
                                                    Some(text) if context => {
                                                        (' ', text.as_str(), None, theme::MUTED)
                                                    }
                                                    Some(text) => (
                                                        '-',
                                                        text.as_str(),
                                                        accepted.then_some(del_tint),
                                                        if accepted {
                                                            theme::TEXT
                                                        } else {
                                                            theme::MUTED
                                                        },
                                                    ),
                                                    None => (' ', "", None, theme::MUTED),
                                                };
                                                let (rp, rt, rbg, rc) = match right {
                                                    Some(text) if context => {
                                                        (' ', text.as_str(), None, theme::MUTED)
                                                    }
                                                    Some(text) => (
                                                        '+',
                                                        text.as_str(),
                                                        accepted.then_some(add_tint),
                                                        if accepted {
                                                            theme::TEXT
                                                        } else {
                                                            theme::MUTED
                                                        },
                                                    ),
                                                    None => (' ', "", None, theme::MUTED),
                                                };
                                                diff_line(&mut cols[0], lp, lt, lbg, lc);
                                                diff_line(&mut cols[1], rp, rt, rbg, rc);
                                            }
                                        });
                                    });
                            } else {
                                egui::Frame::NONE
                                    .fill(theme::PANEL)
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for line in render_hunk(file.base(), hunk, 3) {
                                            match line {
                                                DiffLine::Add(text) => diff_line(
                                                    ui,
                                                    '+',
                                                    &text,
                                                    accepted.then_some(add_tint),
                                                    if accepted {
                                                        theme::TEXT
                                                    } else {
                                                        theme::MUTED
                                                    },
                                                ),
                                                DiffLine::Remove(text) => diff_line(
                                                    ui,
                                                    '-',
                                                    &text,
                                                    accepted.then_some(del_tint),
                                                    if accepted {
                                                        theme::TEXT
                                                    } else {
                                                        theme::MUTED
                                                    },
                                                ),
                                                DiffLine::Context(text) => {
                                                    diff_line(ui, ' ', &text, None, theme::MUTED)
                                                }
                                            }
                                        }
                                    });
                            }
                            ui.add_space(6.0);
                        }
                    });
                    ui.add_space(6.0);
                }
            });

        if keep_all {
            self.review.clear();
            self.show_review = false;
            self.status = "all changes kept".into();
        }
        if apply_all {
            self.review_apply_all();
        }
        if let Some(index) = keep_file {
            self.review_keep_file(index);
        }
        if let Some(index) = revert_file {
            self.review_revert_file(index);
        }
        if revert_all {
            self.revert_agent_changes();
        }
        if let Some((file, hunk)) = toggle {
            self.review_toggle_hunk(file, hunk);
        }
    }

    fn ensure_terminal(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let cwd = self.active_project_path();
        match Terminal::spawn(&cwd, 100, 24) {
            Ok(terminal) => {
                self.terminal = Some(terminal);
                self.status = "terminal started".into();
            }
            Err(err) => self.report_error(format!("terminal: {err}")),
        }
    }

    /// Bring the terminal forward in the extras panel (Ctrl+`).
    fn toggle_terminal(&mut self) {
        self.open_tool_tab(SidebarTab::Terminal);
        self.ensure_terminal();
        self.terminal_focus = true;
        self.terminal_scroll = 0;
    }

    fn render_terminal(&mut self, ui: &mut egui::Ui) {
        let mut scroll = self.terminal_scroll;
        // Wheel scrolls back through the screen buffer.
        let wheel = ui.input(|i| i.raw_scroll_delta.y);
        let input_id = ui.id().with("terminal-input");
        self.terminal_input_id = Some(input_id);
        let Some(term) = self.terminal.as_mut() else {
            return;
        };
        // Shell output arrives on a reader thread; poll it at ~20 fps so the
        // prompt and command output appear without needing mouse movement.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
        if term.drain() {
            ui.ctx().request_repaint();
        }

        let font = egui::FontId::monospace(12.5);
        let (char_w, line_h) = ui.fonts(|f| {
            (
                f.glyph_width(&font, 'M').max(1.0),
                f.row_height(&font).max(1.0),
            )
        });
        let available = ui.available_size();
        let cols = ((available.x / char_w).floor() as u16).max(2);
        let rows = ((available.y / line_h).floor() as u16).max(2);
        if (cols, rows) != (term.cols(), term.rows()) {
            term.resize(cols, rows);
        }

        let scrollback = term.screen().scrollback_len();
        if wheel != 0.0 {
            let step = ((wheel.abs() / 24.0).ceil() as usize).max(1);
            if wheel > 0.0 {
                scroll = (scroll + step).min(scrollback);
            } else {
                scroll = scroll.saturating_sub(step);
            }
        }
        scroll = scroll.min(scrollback);
        let start = scrollback - scroll;

        let (rect, _) = ui.allocate_exact_size(available, egui::Sense::hover());
        let response = ui
            .interact(rect, input_id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::Text);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme::BG);

        let rows_n = term.screen().rows();
        for row in 0..rows_n {
            let cells = term.screen().row_cells(start + row);
            let y = rect.top() + row as f32 * line_h;
            let mut begin = 0;
            while begin < cells.len() {
                let style = cells[begin].style;
                let mut end = begin + 1;
                while end < cells.len() && cells[end].style == style {
                    end += 1;
                }
                let text: String = cells[begin..end].iter().map(|cell| cell.ch).collect();
                let (fg, bg) = resolve_terminal_style(style);
                let x = rect.left() + begin as f32 * char_w;
                let width = (end - begin) as f32 * char_w;
                if bg != theme::BG {
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, line_h)),
                        0.0,
                        bg,
                    );
                }
                if !text.trim().is_empty() {
                    painter.text(
                        egui::pos2(x, y),
                        egui::Align2::LEFT_TOP,
                        text,
                        font.clone(),
                        fg,
                    );
                }
                if style.underline {
                    painter.line_segment(
                        [
                            egui::pos2(x, y + line_h - 1.0),
                            egui::pos2(x + width, y + line_h - 1.0),
                        ],
                        egui::Stroke::new(1.0_f32, fg),
                    );
                }
                begin = end;
            }
        }

        if term.screen().cursor_visible() && scroll == 0 {
            let (row, col) = term.screen().cursor();
            let x = rect.left() + col as f32 * char_w;
            let y = rect.top() + row as f32 * line_h;
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(2.0, line_h)),
                0.0,
                theme::TEXT.gamma_multiply(0.85),
            );
        }

        // Keyboard input when focused. Using the response's own id makes egui's
        // focus bookkeeping stable across frames.
        if response.clicked() || response.double_clicked() {
            response.request_focus();
        }
        let focused = response.has_focus();
        if !focused {
            painter.text(
                egui::pos2(rect.right() - 8.0, rect.top() + 6.0),
                egui::Align2::RIGHT_TOP,
                "click to type",
                egui::FontId::proportional(10.0),
                theme::MUTED.gamma_multiply(0.8),
            );
        }
        if focused {
            let events = ui.input(|i| i.events.clone());
            let mut bytes = Vec::new();
            for event in events {
                match event {
                    egui::Event::Text(text) => bytes.extend_from_slice(text.as_bytes()),
                    egui::Event::Paste(text) => bytes.extend_from_slice(text.as_bytes()),
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if let Some(sequence) = key_sequence(key, modifiers) {
                            bytes.extend_from_slice(&sequence);
                        }
                    }
                    _ => {}
                }
            }
            if !bytes.is_empty() {
                term.input(&bytes);
                scroll = 0;
            }
        }

        if wheel != 0.0 {
            ui.ctx().request_repaint();
        }
        self.terminal_scroll = scroll;
    }

    fn git_window(&mut self, ctx: &egui::Context) {
        let Some((path, text)) = self.git_diff.as_ref() else {
            return;
        };

        let close = modal(ctx, "git-diff", &format!("Diff — {path}"), 820.0, |ui| {
            egui::ScrollArea::both().max_height(520.0).show(ui, |ui| {
                for line in text.lines() {
                    let color = if line.starts_with('+') && !line.starts_with("+++") {
                        theme::SYN_STRING
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        theme::DANGER
                    } else if line.starts_with("@@") {
                        theme::SYN_TYPE
                    } else {
                        theme::TEXT
                    };
                    ui.label(
                        egui::RichText::new(line)
                            .monospace()
                            .size(11.5)
                            .color(color),
                    );
                }
            });
        });

        if close {
            self.git_diff = None;
        }
    }

    fn poll_probe(&mut self) {
        while let Ok((provider, result)) = self.probe_rx.try_recv() {
            self.probe_status = Some((provider, result));
        }
    }

    fn start_probe(&mut self) {
        let id = self.settings_provider.clone();
        if self.core.provider_config(&id).is_none() {
            self.probe_status = Some((id, "unknown provider".into()));
            return;
        }

        let model = self.model.clone();
        let tx = self.probe_tx.clone();
        self.probe_status = Some((id.clone(), "testing…".into()));

        if self.daemon {
            // Thin client: the daemon owns the providers, so it runs the probe
            // and the API key never leaves the daemon. No in-process fallback.
            self.rt.spawn(async move {
                let result = match ide_server::proto::CoreClient::connect(
                    ide_server::transport::DEFAULT_PIPE,
                )
                .await
                {
                    Ok(mut daemon) => match daemon.probe(&id, &model).await {
                        Ok(message) => message,
                        Err(err) => format!("error: {err}"),
                    },
                    Err(err) => format!("error: {err}"),
                };
                let _ = tx.send((id, result));
            });
            return;
        }

        // In-process mode (`RUSH_DAEMON=0` / the demo harness).
        let Some(client) = self.core.provider_client(&id) else {
            self.probe_status = Some((id, "unknown provider".into()));
            return;
        };
        let Some(credentials) = self.core.probe_credentials(&id) else {
            self.probe_status = Some((id, "no API key configured".into()));
            return;
        };
        self.rt.spawn(async move {
            let result = match client.probe(&credentials, &model).await {
                Ok(message) => message,
                Err(err) => format!("error: {err}"),
            };
            let _ = tx.send((id, result));
        });
    }

    /// Re-fetch the provider's model list. Returns `true` when it instead opened
    /// the Integrations manager because the provider has no API key yet.
    fn fetch_models(&mut self) -> bool {
        let id = self.provider_id.clone();
        if self.core.provider_config(&id).is_none() {
            self.report_error("unknown provider");
            return false;
        }
        if !self.daemon && self.core.probe_credentials(&id).is_none() {
            // In-process mode with no key. There are no accounts — take the user
            // to the Integrations manager to connect it.
            self.open_integrations_for(&id);
            return true;
        }
        self.status = format!("fetching models for {id}…");
        self.spawn_models_fetch(&id);
        false
    }

    /// Fetch a provider's model list. In daemon mode this is always over the pipe
    /// (the daemon owns the providers); the in-process provider client is used
    /// only when the daemon is disabled.
    fn spawn_models_fetch(&mut self, id: &str) {
        let tx = self.models_tx.clone();
        let id = id.to_string();
        if self.daemon {
            self.rt.spawn(async move {
                let result = match ide_server::proto::CoreClient::connect(
                    ide_server::transport::DEFAULT_PIPE,
                )
                .await
                {
                    Ok(mut daemon) => daemon.list_models(&id).await,
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send((id, result));
            });
            return;
        }
        let client = self.core.provider_client(&id);
        let credentials = self.core.probe_credentials(&id);
        self.rt.spawn(async move {
            let result = match (client, credentials) {
                (Some(client), Some(credentials)) => client
                    .list_models(&credentials)
                    .await
                    .map_err(|err| err.to_string()),
                _ => Err("no provider client available".to_string()),
            };
            let _ = tx.send((id, result));
        });
    }

    /// Check GitHub for a newer release (in-app update check). The repository is
    /// `UiPrefs::update_repo` (`owner/name`); empty disables the check.
    fn check_for_updates(&mut self) {
        let repo = self.core.config().ui.update_repo.trim().to_string();
        if repo.is_empty() {
            self.report_error("Set an update repository in Settings → About");
            return;
        }
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.status = format!("checking {repo} for updates…");
        let tx = self.update_tx.clone();
        self.rt.spawn(async move {
            let result = fetch_latest_tag(&repo).await;
            let _ = tx.send(result);
        });
    }

    fn poll_update(&mut self) {
        while let Ok(result) = self.update_rx.try_recv() {
            self.update_checking = false;
            let current = env!("CARGO_PKG_VERSION");
            match result {
                Ok(tag) => {
                    if is_newer_version(&tag, current) {
                        self.status = format!("Update available: {tag} (you have v{current})");
                    } else {
                        self.status = format!("Up to date (v{current})");
                    }
                }
                Err(err) => self.report_error(format!("update check: {err}")),
            }
        }
    }

    fn poll_models(&mut self) {
        while let Ok((provider, result)) = self.models_rx.try_recv() {
            self.models_fetching.remove(&provider);
            match result {
                Ok(mut models) => {
                    models.dedup();
                    self.models_cache.insert(provider.clone(), models.clone());
                    if provider == self.provider_id {
                        self.status = format!("{} models", models.len());
                        self.models = models;
                    }
                }
                Err(err) => {
                    if provider == self.provider_id {
                        self.report_error(format!("models: {err}"));
                    }
                }
            }
        }
    }

    /// Kick off a background model fetch for one provider (skip if it has no
    /// API key, no client, or a fetch is already running).
    fn fetch_models_for(&mut self, id: &str) {
        if self.models_fetching.contains(id) || self.models_cache.contains_key(id) {
            return;
        }
        if self.core.provider_config(id).is_none() {
            return;
        }
        // In-process mode needs a usable key; in daemon mode the daemon decides.
        if !self.daemon && self.core.probe_credentials(id).is_none() {
            return;
        }
        self.models_fetching.insert(id.to_string());
        self.spawn_models_fetch(id);
    }

    /// Fetch metadata (context window, modalities, capabilities) for models.
    /// OpenRouter publishes it publicly; the result is cached in
    /// `Config::model_meta` and matched to other providers by model name.
    fn fetch_model_metadata(&mut self) {
        if self.meta_fetching || self.meta_fetched {
            return;
        }
        self.meta_fetching = true;
        let tx = self.meta_tx.clone();
        self.rt.spawn(async move {
            let result = fetch_openrouter_metadata().await;
            let _ = tx.send(result);
        });
    }

    fn poll_model_metadata(&mut self) {
        while let Ok(result) = self.meta_rx.try_recv() {
            self.meta_fetching = false;
            self.meta_fetched = true;
            match result {
                Ok(entries) => {
                    {
                        let config = self.core.config_mut();
                        for (key, meta) in entries {
                            config.model_meta.insert(key, meta);
                        }
                    }
                    self.save_config();
                    tracing::info!("model metadata updated");
                }
                Err(err) => tracing::warn!(error = %err, "model metadata fetch failed"),
            }
        }
    }

    /// Fetch models for every connected provider so Manage models can list them.
    fn fetch_all_models(&mut self) {
        self.fetch_model_metadata();
        for provider in self.core.provider_ids() {
            self.fetch_models_for(&provider);
        }
    }

    fn add_mcp_server_from_fields(&mut self) {
        let name = self.new_mcp_name.trim().to_string();
        if name.is_empty() {
            self.report_error("mcp server needs a name");
            return;
        }
        let transport = if self.new_mcp_http {
            McpTransportKind::Http
        } else {
            McpTransportKind::Stdio
        };
        let command = if self.new_mcp_http {
            None
        } else {
            nonempty(&self.new_mcp_command)
        };
        let url = if self.new_mcp_http {
            nonempty(&self.new_mcp_url)
        } else {
            None
        };
        let args = self
            .new_mcp_args
            .split_whitespace()
            .map(str::to_string)
            .collect();

        self.core.add_mcp_server(McpServerConfig {
            name,
            enabled: true,
            transport,
            command,
            args,
            env: Vec::new(),
            url,
            description: None,
        });

        self.new_mcp_name.clear();
        self.new_mcp_command.clear();
        self.new_mcp_args.clear();
        self.new_mcp_url.clear();
    }

    fn reconnect_mcp(&mut self) {
        let configs: Vec<McpServerConfig> = self
            .core
            .mcp_servers()
            .iter()
            .filter(|server| server.enabled)
            .cloned()
            .collect();
        self.mcp_rx = Some(spawn_mcp_connect(configs));
        self.status = "connecting mcp…".into();
        // The daemon connects MCP servers at boot; push the new config and
        // restart it so its turns see the change too.
        if self.daemon {
            self.save_config();
            self.restart_daemon();
        }
    }

    fn save_all(&mut self) {
        let mut saved = 0;
        for file in &mut self.files {
            if file.dirty && std::fs::write(&file.path, file.buffer.text().as_bytes()).is_ok() {
                file.dirty = false;
                crate::backup::remove(&file.path);
                saved += 1;
            }
        }
        self.status = format!("saved {saved} file(s)");
    }

    /// Scan the project for lines containing `search_query`.
    fn run_search(&mut self) {
        let query = self.search_query.trim().to_string();
        if query.chars().count() < 2 {
            self.search_results.clear();
            self.report_error("search needs at least 2 characters");
            return;
        }
        let root = self.active_project_path();
        self.search_results = collect_hits(
            &root,
            &query,
            self.search_case,
            400,
            &self.project_settings.ignore,
        );
        self.status = format!("{} hit(s) across the project", self.search_results.len());
    }

    fn open_search_hit(&mut self, index: usize) {
        let Some(hit) = self.search_results.get(index) else {
            return;
        };
        let (path, line) = (hit.path.clone(), hit.line);
        self.pending_goto_line = Some(line);
        self.open_file(path);
    }

    /// `RUSH_DEMO_FULL`: fill every surface from one flag — a real temp project on
    /// disk, Home projects + sessions, a rich transcript, a project memory vault,
    /// an open file, a seeded review, and the tools panel open on Review. Writes
    /// only to temp/config dirs, never the repo.
    fn seed_demo_full(&mut self) {
        // A stable demo root (not per-PID): repeated demo runs reuse one project row
        // instead of appending a new "Aurora" to Home each launch.
        let root = std::env::temp_dir().join("rush-demo-full");
        let _ = std::fs::remove_dir_all(&root);
        write_demo_project(&root);
        write_demo_memory(
            &ide_agent::memory::project_vault_dir(&root),
            &ide_agent::memory::app_vault_dir(&ide_core::config::Config::dir()),
        );

        // Home's Projects rail gets a few entries. "Aurora" is the real temp tree
        // below, so the fake rails use other names (no duplicate Aurora row).
        for name in ["Tide", "Lumen"] {
            let id = self
                .core
                .config_mut()
                .remember_project(format!("C:/demo/{name}"));
            self.core.config_mut().set_project_name(id, name);
        }

        // The active project is the real temp tree, with a named session.
        let id = self.core.config_mut().remember_project(root.clone());
        self.core.config_mut().set_project_name(id, "Aurora");
        self.active_project = Some(id);
        self.show_home = false;
        self.core.load_sessions(id);
        let session = self
            .core
            .create_session(id, "Add a stale-rlib guard to the release build");
        self.session_id = Some(session.id);
        self.open_chats.clear();
        self.open_chats.push(session.id);

        self.chat = demo_transcript();
        self.plan = vec![
            TodoItem::new("Read the provider config", TaskStatus::Completed),
            TodoItem::new("Add a stale-rlib guard", TaskStatus::Completed),
            TodoItem {
                content: "Wire the release build check".into(),
                status: TaskStatus::InProgress,
                active_form: Some("Wiring the release build check".into()),
            },
            TodoItem::new("Run the workspace tests", TaskStatus::Pending),
        ];
        self.last_usage = Some(TokenUsage {
            input_tokens: 1240,
            output_tokens: 318,
            ..Default::default()
        });
        // The header's context ring + cost estimate.
        self.context_used = 152_000;
        self.session_cost = 0.05;
        // What the context is spent on, for the ring's hover panel.
        self.last_estimate = Some(ide_agent::RequestEstimate {
            system: 12_400,
            conversation: 118_000,
            tools: 21_600,
        });

        // Read the Memory tab from the project's real vault, not a temp override.
        self.memory_demo_dirs = None;
        self.memory_view.invalidate();

        // A file in the editor, a review in the tools panel.
        self.open_file(root.join("src/agent.rs"));
        self.seed_demo_review();
        self.show_review = false;
        self.open_tool_tab(SidebarTab::Review);

        // A composer mention popup, for the screenshot harness.
        if std::env::var_os("RUSH_DEMO_MENTION").is_some() {
            self.input = "refactor @theme".into();
            self.mention = Some(Mention {
                start: 9,
                end: 15,
                query: "theme".into(),
            });
            self.mention_index = 0;
        }
    }

    /// Seed a synthetic memory vault so the Memory tab's graph can be inspected
    /// without a live agent (`RUSH_DEMO_MEMORY=1`). Writes to a temp dir, never
    /// into the repo.
    fn seed_demo_memory(&mut self) {
        let base = std::env::temp_dir().join(format!("rush-demo-memory-{}", std::process::id()));
        let project = base.join("project");
        let app = base.join("app");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::create_dir_all(&project);
        let _ = std::fs::create_dir_all(&app);
        write_demo_memory(&project, &app);

        self.memory_demo_dirs = Some((project, app));
        self.memory_view.invalidate();
        self.open_tool_tab(SidebarTab::Memory);
    }

    /// Seed a synthetic diff so the review surface can be inspected without a
    /// live agent (`RUSH_DEMO_REVIEW=1`).
    fn seed_demo_review(&mut self) {
        let root = self.active_project_path();
        let base = "use std::collections::HashMap;\n\nfn main() {\n    println!(\"hi\");\n}\n";
        let after =
            "use std::collections::HashMap;\nuse std::sync::Arc;\n\nfn main() {\n    let greeting = \"hello\";\n    println!(\"{greeting}\");\n}\n";
        let hunks = diff_hunks(base, after);
        self.review.push(ReviewFile {
            path: root.join("src/demo.rs"),
            display: "src/demo.rs".into(),
            before: Some(base.to_string()),
            accepted: vec![true; hunks.len()],
            hunks,
            captured: after.to_string(),
        });

        let base2 = "fn one() {}\nfn two() {}\nfn three() {}\n";
        let after2 =
            "fn one() {}\nfn two() {}\nfn three() {}\n\nfn four() {\n    // new helper\n}\n";
        let hunks2 = diff_hunks(base2, after2);
        self.review.push(ReviewFile {
            path: root.join("src/util.rs"),
            display: "src/util.rs".into(),
            before: Some(base2.to_string()),
            accepted: vec![false; hunks2.len()],
            hunks: hunks2,
            captured: after2.to_string(),
        });
        self.show_review = true;
    }

    fn command_names(&self) -> Vec<&'static str> {
        vec![
            "Save file",
            "Save all files",
            "Close file",
            "New session",
            "Refresh git",
            "Review changes",
            "Toggle terminal",
            "Open browser",
            "Explorer",
            "Search in files",
            "Source control",
            "Problems",
            "Outline",
            "Memory",
            "Go to definition",
            "Find references",
            "Go to type definition",
            "Go to implementation",
            "Code actions",
            "Workspace symbols",
            "Completion",
            "Format document",
            "Rename symbol",
            "Skills & MCP",
            "Fetch models",
            "Test provider",
            "Reconnect MCP",
            "Export session (markdown)",
            "Export session (JSON)",
            "Export config",
            "Import config",
            "Add folder to workspace",
            "Open sample project",
            "Ignore the active file",
            "Ignore the active file's folder",
            "Revert agent changes",
            "Open settings",
            "Agent setup",
            "Show logs",
            "Context budget",
            "Check for updates",
            "Quit",
        ]
    }

    fn execute_command(&mut self, ctx: &egui::Context, command: &str) {
        match command {
            "Save file" => self.save_file(),
            "Save all files" => self.save_all(),
            "Close file" => {
                if let Some(index) = self.active_file {
                    self.close_file(index);
                }
            }
            "New session" => {
                if let Some(project_id) = self.active_project {
                    if let Some(session) = self.new_session(project_id, "New session") {
                        self.switch_to_session(session.id);
                        self.chat.clear();
                        self.show_chat_panel = true;
                        self.show_home = false;
                    }
                }
            }
            "Refresh git" => self.refresh_git(),
            "Review changes" => {
                if self.review.is_empty() {
                    self.status = "no changes to review".into();
                } else {
                    self.show_review = true;
                }
            }
            "Toggle terminal" => self.toggle_terminal(),
            "Open browser" => self.open_tool_tab(SidebarTab::Browser),
            "Explorer" => self.open_tool_tab(SidebarTab::Files),
            "Search in files" => self.open_tool_tab(SidebarTab::Search),
            "Source control" => self.open_tool_tab(SidebarTab::Git),
            "Problems" => self.open_tool_tab(SidebarTab::Diagnostics),
            "Outline" => self.open_tool_tab(SidebarTab::Outline),
            "Memory" => self.open_tool_tab(SidebarTab::Memory),
            "Go to definition" => self.request_definition(),
            "Find references" => self.request_references(),
            "Go to type definition" => self.request_type_definition(),
            "Go to implementation" => self.request_implementation(),
            "Code actions" => self.request_code_actions(),
            "Workspace symbols" => {
                self.workspace_symbols_open = true;
                self.workspace_query.clear();
                self.request_workspace_symbols();
            }
            "Completion" => self.request_completion(),
            "Format document" => self.request_format(),
            "Rename symbol" => {
                if self.active_file.is_some() {
                    self.rename_open = true;
                    self.rename_input.clear();
                }
            }
            "Skills & MCP" => self.open_tool_tab(SidebarTab::Tools),
            "Fetch models" => {
                self.fetch_models();
            }
            "Test provider" => {
                self.settings_provider = self.provider_id.clone();
                self.start_probe();
            }
            "Reconnect MCP" => self.reconnect_mcp(),
            "Export session (markdown)" => self.export_session(true),
            "Export session (JSON)" => self.export_session(false),
            "Export config" => self.export_config(),
            "Import config" => self.import_config(),
            "Add folder to workspace" => self.add_workspace_folder(),
            "Open sample project" => self.open_sample_project(),
            "Ignore the active file" => self.ignore_active(false),
            "Ignore the active file's folder" => self.ignore_active(true),
            "Revert agent changes" => self.revert_agent_changes(),
            "Open settings" => self.show_settings = true,
            "Agent setup" => {
                self.show_settings = false;
                self.show_agent_setup = true;
                self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
            }
            "Show logs" => self.logs_open = true,
            "Context budget" => self.show_context = true,
            "Check for updates" => self.check_for_updates(),
            "Quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        if !self.palette_open {
            return;
        }

        let query = self.palette_query.to_lowercase();
        let mut entries: Vec<PaletteEntry> = self
            .command_names()
            .into_iter()
            .filter(|command| query.is_empty() || command.to_lowercase().contains(&query))
            .map(PaletteEntry::Command)
            .collect();
        // File mode: a non-empty query also lists matching files in the project.
        if !query.trim().is_empty() {
            let root = self.active_project_path();
            for path in find_files(&root, &query, 40, &self.project_settings.ignore) {
                let label = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .display()
                    .to_string()
                    .replace('\\', "/");
                entries.push(PaletteEntry::File { path, label });
            }
        }

        let mut chosen: Option<PaletteEntry> = None;
        let drop = 170.0 - ctx.screen_rect().height() * 0.5;

        let close = modal_at(ctx, "palette", "Command palette", 560.0, drop, |ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.palette_query)
                    .hint_text("type a command or file…")
                    .desired_width(f32::INFINITY),
            );
            response.request_focus();
            if response.changed() {
                self.palette_index = 0;
            }

            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    if entries.is_empty() {
                        ui.label(
                            egui::RichText::new("no matches")
                                .color(theme::MUTED)
                                .size(12.0),
                        );
                    }
                    for (index, entry) in entries.iter().enumerate() {
                        let selected = index == self.palette_index;
                        match entry {
                            PaletteEntry::Command(command) => {
                                if ui.selectable_label(selected, *command).clicked() {
                                    chosen = Some(PaletteEntry::Command(command));
                                }
                            }
                            PaletteEntry::File { path, label } => {
                                if ui.selectable_label(selected, label).clicked() {
                                    chosen = Some(PaletteEntry::File {
                                        path: path.clone(),
                                        label: label.clone(),
                                    });
                                }
                            }
                        }
                    }
                });

            if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                self.palette_index = (self.palette_index + 1).min(entries.len().saturating_sub(1));
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                self.palette_index = self.palette_index.saturating_sub(1);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(entry) = entries.get(self.palette_index) {
                    chosen = Some(match entry {
                        PaletteEntry::Command(command) => PaletteEntry::Command(command),
                        PaletteEntry::File { path, label } => PaletteEntry::File {
                            path: path.clone(),
                            label: label.clone(),
                        },
                    });
                }
            }
        });

        if let Some(entry) = chosen {
            match entry {
                PaletteEntry::Command(command) => self.execute_command(ctx, command),
                PaletteEntry::File { path, .. } => self.open_file(path),
            }
            self.palette_open = false;
            self.palette_query.clear();
        } else if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.palette_open = false;
            self.palette_query.clear();
        }
    }

    // ---------------------------------------------------------------------
    // UI
    // ---------------------------------------------------------------------

    fn top_bar(&mut self, ctx: &egui::Context) {
        let outer = egui::Frame::NONE
            .fill(theme::BG)
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 0,
            });
        egui::TopBottomPanel::top("top")
            .exact_height(54.0)
            .show_separator_line(false)
            .frame(outer)
            .show(ctx, |ui| {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(6, 0))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height());
                        ui.horizontal_centered(|ui| {
                            // Right-to-left: window controls hug the right edge.
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if window_button(ui, icons::Icon::Close, true).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    let icon = if maximized {
                                        icons::Icon::Restore
                                    } else {
                                        icons::Icon::Maximize
                                    };
                                    if window_button(ui, icon, false).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                                            !maximized,
                                        ));
                                    }
                                    if window_button(ui, icons::Icon::Minimize, false).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(
                                            true,
                                        ));
                                    }

                                    // The rest of the bar is home + chat tabs + a drag handle.
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(4.0);
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::Home,
                                                38.0,
                                                if self.show_home {
                                                    theme::TEXT
                                                } else {
                                                    theme::MUTED
                                                },
                                            )
                                            .on_hover_text("Home")
                                            .clicked()
                                            {
                                                if self.show_agent_setup {
                                                    self.show_agent_setup = false;
                                                }
                                                self.show_home = !self.show_home;
                                                self.model_menu_open = false;
                                            }

                                            // The chat-panel toggle now lives in
                                            // the Agent header (see `agent_body`),
                                            // so the top bar stays home + tabs.
                                            ui.add_space(6.0);

                                            self.chat_tabs(ui);

                                            let (_, drag) = ui.allocate_exact_size(
                                                egui::vec2(ui.available_width().max(0.0), 46.0),
                                                egui::Sense::click_and_drag(),
                                            );
                                            if drag.drag_started() {
                                                ctx.send_viewport_cmd(
                                                    egui::ViewportCommand::StartDrag,
                                                );
                                            }
                                            if drag.double_clicked() {
                                                ctx.send_viewport_cmd(
                                                    egui::ViewportCommand::Maximized(!maximized),
                                                );
                                            }
                                        },
                                    );
                                },
                            );
                        });
                    });
            });
    }

    /// The top strip: one tab per open chat (switch on click, ✕ to close),
    /// plus a "+" for a new chat. Tabs are **global**: they stay put when the
    /// user switches between projects on Home.
    fn chat_tabs(&mut self, ui: &mut egui::Ui) {
        // Each entry keeps its position in `open_chats` so a drag can reorder
        // that vector. Sessions are resolved across every project's cache.
        let open: Vec<(usize, ide_core::Session)> = self
            .open_chats
            .iter()
            .enumerate()
            .filter_map(|(position, id)| {
                self.find_session_in_cache(*id)
                    .map(|session| (position, session))
            })
            .collect();

        let mut activate: Option<SessionId> = None;
        let mut close: Option<SessionId> = None;
        let mut drag = self.tab_drag;
        let mut hover_index: Option<usize> = None;
        for (display_index, (_, session)) in open.iter().enumerate() {
            // Stop before the tabs eat the window controls' drag area.
            if ui.available_width() < 150.0 {
                break;
            }
            let selected = self.session_id == Some(session.id);
            let (tab, shut) = chat_tab(ui, session.id, &session.title, selected);
            if tab.drag_started() {
                drag = Some((TabStrip::Chat, display_index));
            }
            let dragging = matches!(drag, Some((TabStrip::Chat, _)));
            let hovered = ui
                .ctx()
                .pointer_latest_pos()
                .map(|pointer| tab.rect.contains(pointer))
                .unwrap_or(false);
            if dragging && hovered {
                hover_index = Some(display_index);
                ui.painter().rect_stroke(
                    tab.rect,
                    egui::CornerRadius::same(9),
                    egui::Stroke::new(1.5_f32, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if shut.clicked() {
                close = Some(session.id);
            } else if tab.clicked() {
                activate = Some(session.id);
            }
        }
        if matches!(drag, Some((TabStrip::Chat, _))) {
            if ui.ctx().input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                // Drop on release: move the dragged tab to the hovered slot.
                if let (Some((TabStrip::Chat, from)), Some(to)) = (drag, hover_index) {
                    if from != to && from < open.len() && to < open.len() {
                        let positions: Vec<usize> =
                            open.iter().map(|(position, _)| *position).collect();
                        let from_pos = positions[from];
                        let to_pos = positions[to];
                        let item = self.open_chats.remove(from_pos);
                        let to_pos = to_pos.min(self.open_chats.len());
                        self.open_chats.insert(to_pos, item);
                    }
                }
                drag = None;
            }
        }
        self.tab_drag = drag;
        if icons::icon_button(ui, icons::Icon::Plus, 28.0, theme::MUTED)
            .on_hover_text("New chat")
            .clicked()
        {
            self.new_session_from_home();
        }
        if let Some(id) = close {
            self.close_chat(id);
        } else if let Some(id) = activate {
            if let Some((_, session)) = open.into_iter().find(|(_, session)| session.id == id) {
                self.resume_session(session);
            }
        }
    }

    /// The left agent-chat panel, shown while a file owns the centre. It is the
    /// third column: chat · editor · tools.
    fn chat_side_panel(&mut self, ctx: &egui::Context) {
        let panel = egui::SidePanel::left("agent-chat")
            .show_separator_line(false)
            .resizable(true)
            .default_width(self.chat_panel_width)
            // The narrowest width at which the composer row (+ / image / model /
            // effort / send) still fits without spilling past the tray. See
            // `CHAT_PANEL_MIN_WIDTH`.
            .width_range(CHAT_PANEL_MIN_WIDTH..=760.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 0,
                        top: 8,
                        bottom: 8,
                    }),
            );
        let response = panel.show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(8, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(ui.available_height());
                    self.agent_body(ui);
                });
        });
        self.chat_panel_width = response.response.rect.width();
    }

    /// The right "extras" panel: a browser-style tab strip of tools. Each tab
    /// has a name and an ✕ to close it; the "+" opens a chooser for a new tab.
    fn extra_panel(&mut self, ctx: &egui::Context) {
        // Slide the panel in and out. `panel_anim` eases toward `show_extras`.
        let target = if self.show_extras { 1.0 } else { 0.0 };
        if self.reduce_motion {
            self.panel_anim = target;
        } else if (self.panel_anim - target).abs() > 0.001 {
            let dt = ctx.input(|i| i.stable_dt).min(0.05);
            let step = dt / 0.15;
            if self.panel_anim < target {
                self.panel_anim = (self.panel_anim + step).min(1.0);
            } else {
                self.panel_anim = (self.panel_anim - step).max(0.0);
            }
            ctx.request_repaint();
        }
        if self.panel_anim <= 0.001 && !self.show_extras {
            return;
        }
        let ease = ease_out(self.panel_anim).clamp(0.0, 1.0);
        let open = self.panel_anim >= 0.999;

        let mut panel = egui::SidePanel::right("extras")
            .show_separator_line(false)
            .width_range(320.0..=1200.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 8,
                        top: 8,
                        bottom: 8,
                    }),
            );
        if open {
            panel = panel.resizable(true).default_width(self.panel_open_width);
        } else {
            panel = panel
                .resizable(false)
                .exact_width((self.panel_open_width * ease).max(1.0));
        }
        let response = panel.show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    // Fill the whole panel height so the card runs to the
                    // bottom edge instead of stopping after its content.
                    ui.set_min_height(ui.available_height());
                    ui.add_space(1.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // The panel toggle is pinned to the far right
                            // so it never moves, wraps or scrolls away.
                            if icons::icon_button(ui, icons::Icon::Panel, 22.0, theme::ACCENT)
                                .on_hover_text("Hide panel")
                                .clicked()
                            {
                                self.show_extras = false;
                            }
                            // The "+" stays on the same row, next to it.
                            if icons::icon_button(ui, icons::Icon::Plus, 22.0, theme::MUTED)
                                .on_hover_text("New tab")
                                .clicked()
                            {
                                self.extra_tabs.push(ToolTab::new(SidebarTab::New));
                                self.active_extra = Some(self.extra_tabs.len() - 1);
                            }

                            // Tabs take the rest and scroll sideways instead
                            // of widening the panel or wrapping to a new row.
                            let mut activate: Option<usize> = None;
                            let mut close: Option<usize> = None;
                            let mut drag = self.tab_drag;
                            let mut hover_index: Option<usize> = None;
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    egui::ScrollArea::horizontal()
                                        .id_salt("tool-tabs")
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    egui::vec2(6.0, 0.0);
                                                for (index, tab) in
                                                    self.extra_tabs.iter().enumerate()
                                                {
                                                    let selected = self.active_extra == Some(index);
                                                    let (open, shut) = tool_tab(
                                                        ui,
                                                        index,
                                                        tab.kind.icon(),
                                                        &tab.title,
                                                        selected,
                                                    );
                                                    if open.drag_started() {
                                                        drag = Some((TabStrip::Tool, index));
                                                    }
                                                    let dragging =
                                                        matches!(drag, Some((TabStrip::Tool, _)));
                                                    let hovered = ui
                                                        .ctx()
                                                        .pointer_latest_pos()
                                                        .map(|pointer| open.rect.contains(pointer))
                                                        .unwrap_or(false);
                                                    if dragging && hovered {
                                                        hover_index = Some(index);
                                                        ui.painter().rect_stroke(
                                                            open.rect,
                                                            egui::CornerRadius::same(8),
                                                            egui::Stroke::new(
                                                                1.5_f32,
                                                                theme::ACCENT,
                                                            ),
                                                            egui::StrokeKind::Inside,
                                                        );
                                                        ui.ctx().set_cursor_icon(
                                                            egui::CursorIcon::Grabbing,
                                                        );
                                                    }
                                                    if open.clicked() {
                                                        activate = Some(index);
                                                    }
                                                    if shut.clicked() {
                                                        close = Some(index);
                                                    }
                                                }
                                            });
                                        });
                                },
                            );
                            if matches!(drag, Some((TabStrip::Tool, _))) {
                                if ui.ctx().input(|i| i.pointer.primary_down()) {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                } else {
                                    if let (Some((TabStrip::Tool, from)), Some(to)) =
                                        (drag, hover_index)
                                    {
                                        reorder_tabs(
                                            &mut self.extra_tabs,
                                            from,
                                            to,
                                            &mut self.active_extra,
                                        );
                                    }
                                    drag = None;
                                }
                            }
                            self.tab_drag = drag;

                            if let Some(index) = activate {
                                self.active_extra = Some(index);
                            }
                            if let Some(index) = close {
                                self.close_tool_tab(index);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    match self.active_tool_tab() {
                        Some(SidebarTab::New) => self.new_tab_page(ui),
                        Some(SidebarTab::Review) => self.review_body(ui),
                        Some(SidebarTab::Files) => self.files_pane(ui),
                        Some(SidebarTab::Search) => self.search_pane(ui),
                        Some(SidebarTab::Git) => self.git_pane(ui),
                        Some(SidebarTab::Tools) => self.tools_pane(ui),
                        Some(SidebarTab::Terminal) => self.terminal_content(ui),
                        Some(SidebarTab::Browser) => self.browser_content(ui),
                        Some(SidebarTab::Diagnostics) => self.diagnostics_content(ui),
                        Some(SidebarTab::Outline) => self.outline_content(ui),
                        Some(SidebarTab::Memory) => self.memory_content(ui),
                        None => {
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new("No tabs open — click + to add one.")
                                    .color(theme::MUTED)
                                    .size(12.0),
                            );
                        }
                    }
                });
        });
        if open {
            self.panel_open_width = response.response.rect.width();
        }
    }

    /// When the panel is closed, keep a small toggle pinned under the top bar at
    /// the far right so it can be reopened — it stays in place whether the panel
    /// is open or closed.
    fn panel_toggle(&mut self, ctx: &egui::Context) {
        if self.show_home || self.show_settings || self.show_extras || self.panel_anim > 0.001 {
            return;
        }
        let pos = egui::pos2(ctx.screen_rect().right() - 16.0, 86.0);
        egui::Area::new(egui::Id::new("panel-toggle"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::RIGHT_CENTER)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(4, 4))
                    .show(ui, |ui| {
                        if icons::icon_button(ui, icons::Icon::Panel, 22.0, theme::ACCENT)
                            .on_hover_text("Show panel")
                            .clicked()
                        {
                            self.show_extras = true;
                            if self.extra_tabs.is_empty() {
                                self.extra_tabs.push(ToolTab::new(SidebarTab::New));
                                self.active_extra = Some(0);
                            }
                        }
                    });
            });
    }

    /// When the chat panel is hidden, keep a slim collapsed rail on the left so
    /// it can be reopened without covering the editor's file tabs.
    fn chat_collapsed_rail(&mut self, ctx: &egui::Context) {
        if self.show_home
            || self.show_settings
            || self.show_agent_setup
            || self.show_chat_panel
            || self.active_file.is_none()
        {
            return;
        }
        egui::SidePanel::left("agent-chat-collapsed")
            .show_separator_line(false)
            .resizable(false)
            .exact_width(40.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 0,
                        top: 8,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(4, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(ui.available_height());
                        ui.vertical_centered(|ui| {
                            if icons::icon_button(ui, icons::Icon::ChatPanel, 22.0, theme::ACCENT)
                                .on_hover_text("Show chat panel")
                                .clicked()
                            {
                                self.show_chat_panel = true;
                                self.show_home = false;
                                self.model_menu_open = false;
                            }
                        });
                    });
            });
    }

    /// Turn the active tab into `kind` — the blank tab becomes the chosen tool.
    fn set_active_tool_tab(&mut self, kind: SidebarTab) {
        match self.active_extra {
            Some(index) if index < self.extra_tabs.len() => {
                self.extra_tabs[index].kind = kind;
                self.extra_tabs[index].title = kind.title().to_string();
            }
            _ => self.open_tool_tab(kind),
        }
    }

    /// The blank tab's canvas: the options for what this tab should show.
    fn new_tab_page(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<SidebarTab> = None;
        let mut open_file = false;

        ui.add_space((ui.available_height() * 0.26).clamp(24.0, 220.0));

        let width = ui.available_width().min(360.0);
        let side = ((ui.available_width() - width) * 0.5).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    if option_row(ui, icons::Icon::List, "Diff", "CTRL ALT R") {
                        chosen = Some(SidebarTab::Review);
                    }
                    if option_row(ui, icons::Icon::Globe, "Browser", "CTRL ALT B") {
                        chosen = Some(SidebarTab::Browser);
                    }
                    if option_row(ui, icons::Icon::Terminal, "Terminal", "CTRL ALT T") {
                        chosen = Some(SidebarTab::Terminal);
                    }
                    if option_row(ui, icons::Icon::Folder, "Explorer", "CTRL ALT E") {
                        open_file = true;
                    }
                    if option_row(ui, icons::Icon::Branch, "Memory", "CTRL ALT M") {
                        chosen = Some(SidebarTab::Memory);
                    }
                },
            );
        });

        if let Some(kind) = chosen {
            self.set_active_tool_tab(kind);
            if kind == SidebarTab::Terminal {
                self.ensure_terminal();
                self.terminal_focus = true;
            }
        }
        if open_file {
            // The explorer is a tools tab; showing it also brings the editor
            // forward in the centre.
            self.focus_explorer();
            self.show_chat_panel = true;
            self.show_home = false;
        }
    }

    /// The editor surface (centre): open-file pills plus the code editor.
    fn editor_content(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close_tab = None;
        let mut drag = self.tab_drag;
        let mut hover_index: Option<usize> = None;
        ui.horizontal_wrapped(|ui| {
            if self.files.is_empty() {
                ui.label(
                    egui::RichText::new("No file open")
                        .color(theme::MUTED)
                        .size(11.5),
                );
            }
            for (index, file) in self.files.iter().enumerate() {
                let name = file
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file.path.display().to_string());
                let selected = self.active_file == Some(index);
                let (open, shut) = file_tab(ui, index, &name, file.dirty, selected);
                if open.drag_started() {
                    drag = Some((TabStrip::File, index));
                }
                let dragging = matches!(drag, Some((TabStrip::File, _)));
                let hovered = ui
                    .ctx()
                    .pointer_latest_pos()
                    .map(|pointer| open.rect.contains(pointer))
                    .unwrap_or(false);
                if dragging && hovered {
                    hover_index = Some(index);
                    ui.painter().rect_stroke(
                        open.rect,
                        egui::CornerRadius::same(9),
                        egui::Stroke::new(1.5_f32, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                if open.clicked() {
                    activate = Some(index);
                }
                if shut.clicked() {
                    close_tab = Some(index);
                }
            }
        });
        if matches!(drag, Some((TabStrip::File, _))) {
            if ui.ctx().input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                if let (Some((TabStrip::File, from)), Some(to)) = (drag, hover_index) {
                    reorder_tabs(&mut self.files, from, to, &mut self.active_file);
                }
                drag = None;
            }
        }
        self.tab_drag = drag;
        if let Some(index) = activate {
            self.active_file = Some(index);
        }
        if let Some(index) = close_tab {
            self.close_file(index);
        }
        ui.separator();

        let Some(index) = self.active_file.filter(|index| *index < self.files.len()) else {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Open a file from Files, or the command palette.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        };

        // Large files degrade gracefully: plain text (no per-frame highlight) and
        // no minimap, both of which are O(n) over the whole buffer each frame.
        let large_file = self.files[index].buffer.len_chars() > LARGE_FILE_CHARS;

        ui.horizontal(|ui| {
            self.breadcrumb(ui, index);
            if large_file {
                ui.label(
                    egui::RichText::new("· large file (plain)")
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
            if let Some(progress) = &self.lsp_progress {
                ui.label(
                    egui::RichText::new(format!("· {progress}"))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, "Save").clicked() {
                    self.save_file();
                }
                let key = path_key(&self.files[index].path);
                let counts = self
                    .diagnostics
                    .get(&key)
                    .map(|entry| diagnostics_counts(&entry.items))
                    .unwrap_or((0, 0));
                if counts.0 + counts.1 > 0 {
                    let text = format!("{} err · {} warn", counts.0, counts.1);
                    let color = if counts.0 > 0 {
                        theme::DANGER
                    } else {
                        theme::WARN
                    };
                    if ui
                        .add(
                            egui::Label::new(egui::RichText::new(text).color(color).size(11.0))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text("Open Problems")
                        .clicked()
                    {
                        self.open_tool_tab(SidebarTab::Diagnostics);
                    }
                }
            });
        });
        ui.separator();

        if let Some(text) = self.hover_text.clone() {
            let mut close = false;
            egui::Frame::NONE
                .fill(theme::PANEL_ALT)
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(text)
                                .color(theme::TEXT)
                                .size(11.5)
                                .monospace(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                });
            ui.add_space(4.0);
            if close {
                self.hover_text = None;
            }
        }

        if !self.signature_help.is_empty() {
            let mut dismiss = false;
            let signature = self.signature_help.join("\n");
            egui::Frame::NONE
                .fill(theme::PANEL_ALT)
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(signature)
                                .color(theme::TEXT)
                                .size(11.5)
                                .monospace(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                                .clicked()
                            {
                                dismiss = true;
                            }
                        });
                    });
                });
            ui.add_space(4.0);
            if dismiss {
                self.signature_help.clear();
            }
        }

        let mut language = Language::from_path(&self.files[index].path);
        if large_file {
            language = Language::Plain;
        }
        let goto_line = self.pending_goto_line.take();
        let goto_caret = self.pending_caret.take();
        let mut changed = false;
        let mut cursor = self.cursor;

        // Diagnostic lines, for the minimap markers.
        let active_key = path_key(&self.files[index].path);

        let mut error_lines: HashSet<usize> = HashSet::new();
        let mut warn_lines: HashSet<usize> = HashSet::new();
        if let Some(entry) = self.diagnostics.get(&active_key) {
            for diagnostic in &entry.items {
                let line = diagnostic.range.start.line as usize;
                match diagnostic.severity() {
                    ide_lsp::Severity::Error => {
                        error_lines.insert(line);
                    }
                    ide_lsp::Severity::Warning => {
                        warn_lines.insert(line);
                    }
                    _ => {}
                }
            }
        }

        if self.custom_editor {
            let mut state = match self.editor_states.remove(&active_key) {
                Some(state) => state,
                None => {
                    // First render of this file: seed the saved scroll offset.
                    let mut state = crate::editor::EditorState::default();
                    if let Some(y) = self.core.config().ui.file_scroll.get(&active_key) {
                        state.set_scroll_y(*y);
                    }
                    state
                }
            };
            let len = self.files[index].buffer.len_chars();
            if let Some(caret) = goto_caret {
                state.reset(caret.min(len));
            } else if let Some(line) = goto_line {
                let caret = char_index(&self.files[index].buffer.text(), (line, 1));
                state.reset(caret);
            }
            // A find selection overrides the plain caret.
            if let Some((start, end)) = self.pending_selection.take() {
                state.set(start.min(len), end.min(len));
            }
            let find_matches = if self.find_open {
                self.find_matches.clone()
            } else {
                Vec::new()
            };

            let available = ui.available_size();
            let minimap_width = if large_file { 0.0 } else { 70.0 };
            let body_width = if large_file {
                available.x
            } else {
                (available.x - minimap_width - 8.0).max(120.0)
            };
            let mut scroll_y = 0.0;
            let mut content_height = 0.0;
            let mut viewport_height = 0.0;
            let mut minimap_target: Option<f32> = None;
            self.editor_rect = Some(ui.available_rect_before_wrap());
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(body_width, available.y),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let out = crate::editor::show(
                            ui,
                            &mut self.files[index].buffer,
                            language,
                            &mut state,
                            &error_lines,
                            &warn_lines,
                            &find_matches,
                        );
                        changed = out.changed;
                        cursor = out.cursor;
                        scroll_y = out.scroll_y;
                        content_height = out.content_height;
                        viewport_height = out.viewport_height;
                    },
                );
                ui.add_space(4.0);
                if !large_file {
                    minimap_target = draw_minimap(
                        ui,
                        &self.files[index].buffer.text(),
                        egui::vec2(minimap_width, available.y),
                        scroll_y,
                        viewport_height,
                        content_height,
                        &error_lines,
                        &warn_lines,
                    );
                }
            });

            // Click-to-scroll from the minimap: set the editor's scroll offset.
            if let Some(frac) = minimap_target {
                let max = (content_height - viewport_height).max(0.0);
                state.set_scroll_y((frac * content_height).clamp(0.0, max));
            }

            self.editor_states.insert(active_key.clone(), state);
            self.active_scroll_key = Some(active_key.clone());
            self.active_scroll_y = scroll_y;
            self.cursor = cursor;
            if changed {
                self.files[index].dirty = true;
                self.lsp_dirty_at = Some(Instant::now());
            }
            return;
        }

        let pending_scroll = self.pending_scroll_frac.take();
        let editor_content_height = self.editor_content_height;
        let mut minimap_click: Option<f32> = None;
        let mut scroll_offset = 0.0;
        let mut viewport_height = 0.0;
        let mut content_height = 0.0;
        let mut text = self.files[index].buffer.text();
        {
            let goto_index = goto_caret.or_else(|| {
                goto_line.map(|line| {
                    let mut index = 0usize;
                    for (i, part) in text.split('\n').enumerate() {
                        if i + 1 >= line {
                            break;
                        }
                        index += part.chars().count() + 1;
                    }
                    index
                })
            });
            let mut layouter = |ui: &egui::Ui, string: &str, wrap_width: f32| {
                let mut job = highlight::highlight(string, language);
                job.wrap.max_width = wrap_width;
                ui.fonts(|fonts| fonts.layout_job(job))
            };

            self.editor_rect = Some(ui.available_rect_before_wrap());
            let minimap_width = if large_file { 0.0 } else { 70.0 };
            let available = ui.available_size();
            let body_width = if large_file {
                available.x
            } else {
                (available.x - minimap_width - 8.0).max(120.0)
            };
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(body_width, available.y),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
                        if let Some(frac) = pending_scroll {
                            area =
                                area.vertical_scroll_offset(frac * editor_content_height.max(0.0));
                        }
                        if let Some(line) = goto_line {
                            let row_height =
                                ui.fonts(|fonts| fonts.row_height(&egui::FontId::monospace(13.0)));
                            area = area
                                .vertical_scroll_offset(row_height * line.saturating_sub(3) as f32);
                        }
                        let out = area.show(ui, |ui| {
                            let output = egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(30)
                                .margin(egui::Margin {
                                    left: 50,
                                    right: 8,
                                    top: 4,
                                    bottom: 4,
                                })
                                .layouter(&mut layouter)
                                .show(ui);
                            changed = output.response.changed();
                            if let Some(index) = goto_index {
                                let mut state = output.state.clone();
                                let position =
                                    egui::text::CCursor::new(index.min(text.chars().count()));
                                state
                                    .cursor
                                    .set_char_range(Some(egui::text::CCursorRange::one(position)));
                                state.store(ui.ctx(), output.response.id);
                                output.response.request_focus();
                            }
                            if let Some(range) = output.cursor_range {
                                let prefix: String =
                                    text.chars().take(range.primary.ccursor.index).collect();
                                let line = prefix.matches('\n').count() + 1;
                                let column = prefix
                                    .rsplit('\n')
                                    .next()
                                    .map(|line| line.chars().count())
                                    .unwrap_or(0)
                                    + 1;
                                cursor = (line, column);
                            }
                            paint_editor_gutter(
                                ui,
                                &output,
                                cursor.0.saturating_sub(1),
                                &error_lines,
                                &warn_lines,
                            );
                        });
                        scroll_offset = out.state.offset.y;
                        viewport_height = out.inner_rect.height();
                        content_height = out.content_size.y;
                    },
                );
                ui.add_space(4.0);
                if !large_file {
                    minimap_click = draw_minimap(
                        ui,
                        text.as_str(),
                        egui::vec2(minimap_width, available.y),
                        scroll_offset,
                        viewport_height,
                        content_height,
                        &error_lines,
                        &warn_lines,
                    );
                }
            });
        }
        self.editor_content_height = content_height;
        self.active_scroll_key = Some(active_key.clone());
        self.active_scroll_y = scroll_offset;
        if let Some(frac) = minimap_click {
            self.pending_scroll_frac = Some(frac);
            ui.ctx().request_repaint();
        }
        self.cursor = cursor;
        if changed {
            self.files[index].buffer = ide_editor::TextBuffer::from_str(&text);
            self.files[index].dirty = true;
            self.lsp_dirty_at = Some(Instant::now());
        }
    }

    /// The Terminal tools tab.
    fn terminal_content(&mut self, ui: &mut egui::Ui) {
        self.ensure_terminal();
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Terminal, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Terminal");
            if let Some(term) = self.terminal.as_ref() {
                ui.label(
                    egui::RichText::new(short_path(&term.cwd().display().to_string()))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
        });
        ui.separator();
        if self.terminal_focus {
            let id = ui.id().with("terminal-input");
            ui.memory_mut(|memory| memory.request_focus(id));
            self.terminal_focus = false;
        }
        self.render_terminal(ui);
    }

    /// The Browser tools tab: a URL bar that opens pages in the system browser,
    /// with quick links for local dev servers.
    fn browser_content(&mut self, ui: &mut egui::Ui) {
        let mut to_open: Option<String> = None;
        let github = self.git_remote.as_deref().and_then(github_base);

        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Globe, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Browser");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(url) = &github {
                    if theme::ghost_button(ui, "GitHub").clicked() {
                        self.open_github(url);
                    }
                }
            });
        });
        self.github_access_row(ui);
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.browser_url)
                    .hint_text("localhost:5173 or a URL")
                    .desired_width(ui.available_width() - 56.0),
            );
            let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if entered || theme::primary_button(ui, "Go").clicked() {
                to_open = Some(self.browser_url.clone());
            }
        });
        ui.label(
            egui::RichText::new("Pages open in your default browser.")
                .color(theme::MUTED)
                .size(10.5),
        );

        ui.add_space(10.0);
        theme::section_label(ui, "Local servers");
        ui.add_space(4.0);
        for (label, url) in [
            ("localhost:3000", "http://localhost:3000"),
            ("localhost:5173", "http://localhost:5173"),
            ("localhost:8080", "http://localhost:8080"),
            ("localhost:8000", "http://localhost:8000"),
        ] {
            if theme::ghost_button(ui, label).clicked() {
                to_open = Some(url.to_string());
            }
        }

        if !self.browser_history.is_empty() {
            ui.add_space(10.0);
            theme::section_label(ui, "Recent");
            ui.add_space(4.0);
            let mut revisit = None;
            for url in &self.browser_history {
                let response = ui.add(
                    egui::Label::new(
                        egui::RichText::new(shorten(url, 44))
                            .color(theme::MUTED)
                            .size(11.0),
                    )
                    .sense(egui::Sense::click()),
                );
                if response.clicked() {
                    revisit = Some(url.clone());
                }
                response.on_hover_text(url);
            }
            if let Some(url) = revisit {
                to_open = Some(url);
            }
        }

        if let Some(raw) = to_open {
            let url = normalize_url(&raw);
            if url.is_empty() {
                self.report_error("enter a URL first");
            } else {
                open_url(&url);
                self.browser_url = url.clone();
                self.browser_history.retain(|seen| seen != &url);
                self.browser_history.insert(0, url);
                self.browser_history.truncate(8);
            }
        }
    }

    /// The Problems tools tab: diagnostics reported by the language server.
    fn diagnostics_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Alert, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Problems");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(status) = &self.lsp_status {
                    ui.label(egui::RichText::new(status).color(theme::MUTED).size(10.5));
                }
            });
        });
        ui.separator();

        let mut files: Vec<(PathBuf, Vec<ide_lsp::Diagnostic>)> = self
            .diagnostics
            .values()
            .filter(|entry| !entry.items.is_empty())
            .map(|entry| (entry.path.clone(), entry.items.clone()))
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));

        if files.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No problems reported.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut jump: Option<(PathBuf, usize)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (path, items) in &files {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(short_path(&path.display().to_string()))
                            .strong()
                            .size(12.0)
                            .color(theme::TEXT),
                    );
                    for diagnostic in items {
                        let color = match diagnostic.severity() {
                            ide_lsp::Severity::Error => theme::DANGER,
                            ide_lsp::Severity::Warning => theme::WARN,
                            ide_lsp::Severity::Information => theme::INFO,
                            ide_lsp::Severity::Hint => theme::MUTED,
                        };
                        let line = diagnostic.range.start.line as usize + 1;
                        let first = diagnostic
                            .message
                            .lines()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let text = format!("{line}: {first}");
                        let response = ui
                            .add(
                                egui::Label::new(egui::RichText::new(text).color(color).size(11.5))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(&diagnostic.message);
                        if response.clicked() {
                            jump = Some((path.clone(), line));
                        }
                    }
                }
            });

        if let Some((path, line)) = jump {
            self.open_file(path);
            self.pending_goto_line = Some(line);
        }
    }

    /// The Memory tools tab: the project/app vault list or its graph. Clicking a
    /// note opens it in the editor; the agent writes notes with `remember`.
    fn memory_content(&mut self, ui: &mut egui::Ui) {
        let (project, app) = match &self.memory_demo_dirs {
            Some((project, app)) => (project.clone(), app.clone()),
            None => (
                ide_agent::memory::project_vault_dir(&self.active_project_path()),
                ide_agent::memory::app_vault_dir(&ide_core::config::Config::dir()),
            ),
        };
        // Restore the saved graph layout when the scope/project changes.
        let scope = self.memory_view.scope;
        let dir = match scope {
            crate::memory_view::Scope::Project => project.clone(),
            crate::memory_view::Scope::App => app.clone(),
        };
        let key = format!("{}|{}", scope.label(), dir.display());
        let prefix = format!("{key}:");
        if self.memory_layout_key.as_deref() != Some(&key) {
            self.memory_layout_key = Some(key.clone());
            let restored: Vec<(String, (f32, f32))> = {
                let saved = &self.core.config().ui.memory_graph;
                saved
                    .iter()
                    .filter_map(|(k, v)| k.strip_prefix(&prefix).map(|slug| (slug.to_string(), *v)))
                    .collect()
            };
            self.memory_view.set_offsets(restored);
        }
        if let Some(path) = self.memory_view.ui(ui, &project, &app) {
            self.open_file(path);
        }
        // Persist a moved layout once per drag, not every frame.
        if self.memory_view.take_offsets_dirty() {
            let snapshot = self.memory_view.offsets_snapshot();
            {
                let saved = &mut self.core.config_mut().ui.memory_graph;
                saved.retain(|k, _| !k.starts_with(&prefix));
                for (slug, (x, y)) in snapshot {
                    saved.insert(format!("{prefix}{slug}"), (x, y));
                }
            }
            self.save_config();
        }
    }

    /// The Outline tools tab: document symbols from the language server.
    fn outline_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::List, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Outline");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, "Refresh").clicked() {
                    self.request_symbols();
                }
            });
        });
        ui.separator();

        let Some(index) = self.active_file else {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Open a file to see its symbols.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        };
        let path = self.files.get(index).map(|file| file.path.clone());
        if self.lsp.is_none() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No language server configured.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }
        if let Some(path) = &path {
            if self.symbols_path.as_ref() != Some(path) && self.symbols_request.is_none() {
                self.request_symbols();
            }
        }
        if self.symbols.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No symbols (yet).")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut jump: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for symbol in &self.symbols {
                    let indent = if matches!(symbol.kind, 5 | 11 | 12) {
                        0.0
                    } else {
                        12.0
                    };
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 22.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(5),
                            theme::ELEVATED,
                        );
                    }
                    ui.painter().text(
                        egui::pos2(rect.left() + 8.0 + indent, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &symbol.name,
                        egui::FontId::proportional(12.0),
                        theme::TEXT,
                    );
                    ui.painter().text(
                        egui::pos2(rect.right() - 8.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        (symbol.line + 1).to_string(),
                        egui::FontId::proportional(10.0),
                        theme::MUTED,
                    );
                    if response.clicked() {
                        jump = Some(symbol.line as usize + 1);
                    }
                }
            });
        if let Some(line) = jump {
            self.pending_goto_line = Some(line);
        }
    }

    /// The file explorer: an expandable folder tree in the right panel. Folders
    /// expand/collapse, files open in the centre editor, and the active file is
    /// highlighted.
    fn files_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if theme::ghost_button(ui, "Open folder…").clicked() {
                self.choose_project_folder();
            }
        });
        ui.add_space(6.0);

        let root = self.active_project_path();
        if !root.is_dir() {
            ui.label(
                egui::RichText::new("No project open.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut open: Option<PathBuf> = None;
        egui::ScrollArea::vertical()
            .id_salt("file-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Multi-root: extra workspace folders from `.rush/settings.json`
                // are listed first, then the project root.
                for extra in self.project_settings.extra_roots.clone() {
                    if !extra.is_dir() {
                        continue;
                    }
                    let name = extra
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| extra.display().to_string());
                    ui.horizontal(|ui| {
                        icons::icon(ui, icons::Icon::Folder, 14.0, theme::MUTED);
                        ui.label(egui::RichText::new(name).color(theme::MUTED).size(11.0));
                    });
                    self.file_tree(ui, &extra, 0, &mut open);
                    ui.add_space(6.0);
                }
                self.file_tree(ui, &root, 0, &mut open);
            });
        if let Some(path) = open {
            self.open_file(path);
        }
    }

    /// One directory level of the explorer tree. Sub-directories are listed
    /// before files, both alphabetically; `open` receives a file to open when
    /// its row is clicked.
    fn file_tree(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        depth: usize,
        open: &mut Option<PathBuf>,
    ) {
        if depth > 12 {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let ignore = self.project_settings.ignore.clone();
        let mut dirs: Vec<(String, PathBuf)> = Vec::new();
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if is_ignored(&name, &ignore) {
                    continue;
                }
                dirs.push((name, entry.path()));
            } else if kind.is_file() && !name.starts_with('.') && !is_ignored(&name, &ignore) {
                files.push((name, entry.path()));
            }
        }
        dirs.sort_by_key(|(name, _)| name.to_lowercase());
        files.sort_by_key(|(name, _)| name.to_lowercase());

        let open_paths: Vec<PathBuf> = self.files.iter().map(|file| file.path.clone()).collect();
        let active = self
            .active_file
            .and_then(|index| self.files.get(index))
            .map(|file| file.path.clone());

        for (name, path) in dirs {
            let expanded = self.expanded_dirs.contains(&path);
            let mut toggle = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * 10.0);
                let chevron = if expanded {
                    icons::Icon::ChevronDown
                } else {
                    icons::Icon::ChevronRight
                };
                if icons::icon_button(ui, chevron, 16.0, theme::MUTED).clicked() {
                    toggle = true;
                }
                icons::icon(ui, icons::Icon::Folder, 14.0, theme::MUTED);
                if ui
                    .selectable_label(false, egui::RichText::new(name).size(12.0))
                    .clicked()
                {
                    toggle = true;
                }
            });
            if toggle {
                if expanded {
                    self.expanded_dirs.remove(&path);
                } else {
                    self.expanded_dirs.insert(path.clone());
                }
            }
            if self.expanded_dirs.contains(&path) {
                self.file_tree(ui, &path, depth + 1, open);
            }
        }

        for (name, path) in files {
            let is_open = open_paths.iter().any(|p| p == &path);
            let is_active = active.as_deref() == Some(path.as_path());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * 10.0 + 20.0);
                let icon_color = if is_open { theme::ACCENT } else { theme::MUTED };
                icons::icon(ui, icons::Icon::for_file(&name), 14.0, icon_color);
                if ui
                    .selectable_label(is_active, egui::RichText::new(name).size(12.0))
                    .clicked()
                {
                    *open = Some(path.clone());
                }
            });
        }
    }

    fn search_pane(&mut self, ui: &mut egui::Ui) {
        let mut run_search = false;
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.search_query)
                .hint_text("find in files…")
                .desired_width(f32::INFINITY),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            run_search = true;
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.search_case, "Aa");
            if ui.small_button("Find").clicked() {
                run_search = true;
            }
            if !self.search_results.is_empty() {
                ui.label(
                    egui::RichText::new(format!("{} hits", self.search_results.len()))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
        });
        if run_search {
            self.run_search();
        }
        if self.search_results.is_empty() {
            return;
        }
        ui.add_space(6.0);
        let root = self.active_project_path();
        let mut goto = None;
        for (index, hit) in self.search_results.iter().enumerate() {
            let relative = hit
                .path
                .strip_prefix(&root)
                .unwrap_or(&hit.path)
                .display()
                .to_string()
                .replace('\\', "/");
            let label = format!("{relative}:{}  {}", hit.line, hit.preview);
            if ui
                .selectable_label(false, egui::RichText::new(label).size(11.5))
                .clicked()
            {
                goto = Some(index);
            }
        }
        if let Some(index) = goto {
            self.open_search_hit(index);
        }
    }

    fn git_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(branch) = self.git.as_ref().and_then(|g| g.branch.clone()) {
                theme::pill(ui, &branch, theme::ACCENT, theme::ACCENT_DIM);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::icon_button(ui, icons::Icon::Refresh, 26.0, theme::MUTED)
                    .on_hover_text("Refresh")
                    .clicked()
                {
                    self.refresh_git();
                }
            });
        });
        ui.add_space(6.0);

        match self.git.as_ref().map(|g| (g.is_clean(), g.files.clone())) {
            None => {
                ui.label(
                    egui::RichText::new("not a git repository")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            }
            Some((true, _)) => {
                ui.label(egui::RichText::new("clean").color(theme::MUTED).size(12.0));
            }
            Some((false, files)) => {
                for file in files {
                    let code = format!("{}{}", file.index, file.worktree);
                    let selected = self.git_selected.as_deref() == Some(file.path.as_str());
                    if ui
                        .selectable_label(selected, format!("{code}  {}", file.path))
                        .clicked()
                    {
                        self.select_git_file(&file.path);
                    }
                }
            }
        }

        if matches!(self.git.as_ref(), Some(git) if !git.is_clean()) {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::ghost_button(ui, "Stage").clicked() {
                    self.stage_selected();
                }
                if theme::ghost_button(ui, "Unstage").clicked() {
                    self.unstage_selected();
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.git_message)
                        .hint_text("message")
                        .desired_width(240.0),
                );
                if theme::primary_button(ui, "Commit").clicked() {
                    self.commit_git();
                }
            });
        }
    }

    fn tools_pane(&mut self, ui: &mut egui::Ui) {
        theme::section_label(ui, "Skills");
        ui.add_space(4.0);
        if self.core.skills().is_empty() {
            ui.label(
                egui::RichText::new("none discovered")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        } else {
            for skill in self.core.skills().skills() {
                ui.label(
                    egui::RichText::new(format!("✦ {}", skill.name))
                        .color(theme::ACCENT)
                        .size(12.0),
                );
            }
        }

        ui.add_space(14.0);
        theme::section_label(ui, "MCP");
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!("{} tools available", self.core.tool_count()))
                .color(theme::MUTED)
                .size(11.5),
        );
        let servers = self.core.config().mcp_servers.clone();
        if servers.is_empty() {
            ui.label(
                egui::RichText::new("none configured")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        } else {
            for server in servers {
                let color = if server.enabled {
                    theme::ACCENT
                } else {
                    theme::MUTED
                };
                ui.horizontal(|ui| {
                    icons::icon(ui, icons::Icon::Dot, icons::GLYPH, color);
                    ui.label(
                        egui::RichText::new(server.name)
                            .color(theme::MUTED)
                            .size(12.0),
                    );
                });
            }
        }
    }

    /// The agent surface: status row, transcript, docked composer.
    fn agent_body(&mut self, ui: &mut egui::Ui) {
        let panel_rect = ui.max_rect();
        ui.horizontal(|ui| {
            // While a file owns the centre the chat rides in the left panel, so
            // the show/hide toggle sits where the "Agent" label used to be.
            if self.active_file.is_some() {
                let shown = self.show_chat_panel;
                if icons::icon_button(
                    ui,
                    icons::Icon::ChatPanel,
                    22.0,
                    if shown { theme::TEXT } else { theme::MUTED },
                )
                .on_hover_text(if shown {
                    "Hide chat panel"
                } else {
                    "Show chat panel"
                })
                .clicked()
                {
                    self.show_chat_panel = !self.show_chat_panel;
                    self.show_home = false;
                    self.model_menu_open = false;
                }
            } else {
                theme::section_label(ui, "Agent");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.busy {
                    theme::pill(ui, "working", theme::ACCENT, theme::ACCENT_DIM);
                }
                self.context_indicator(ui, panel_rect);
            });
        });
        ui.add_space(2.0);

        let history = self.chat.clone();
        let elapsed = self
            .turn_started
            .map(|start| start.elapsed().as_secs())
            .unwrap_or(0);
        let activity = std::mem::take(&mut self.activity);
        let streaming = std::mem::take(&mut self.streaming);
        let reasoning = std::mem::take(&mut self.reasoning);
        let busy = self.busy;
        let model_name = self.model.clone();
        let retrying = self.retrying.clone();
        let mut empty_action: Option<EmptyChoice> = None;
        let mut open_request: Option<String> = None;
        // Whether the active provider has a usable key (drives the onboarding CTA).
        // Reads config/env only, so it works with a thin core.
        let provider_ready = self.core.provider_has_key(&self.provider_id);

        // The transcript fills the whole column; the composer floats on an
        // opaque rounded tray pinned to the bottom, so messages slide behind it.
        let area = ui.available_rect_before_wrap();
        let tray_height = self.composer_tray_height;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(false)
                    .show(ui, |ui| {
                        if history.is_empty() && !busy {
                            empty_action = render_empty_state(ui, provider_ready);
                        }
                        // The conversation is the one place text is selectable.
                        ui.style_mut().interaction.selectable_labels = true;
                        let mut clicked_file: Option<String> = None;
                        if let Some(image) = render_chat(
                            ui,
                            &history,
                            &mut self.transcript_images,
                            &mut clicked_file,
                        ) {
                            self.preview = Some(image);
                        }
                        if clicked_file.is_some() {
                            open_request = clicked_file;
                        }
                        if busy || !streaming.is_empty() {
                            render_live(
                                ui,
                                &reasoning,
                                &streaming,
                                &activity,
                                elapsed,
                                &model_name,
                                retrying.as_deref(),
                            );
                        }
                        // Leave room so the last message can scroll clear of
                        // the tray instead of hiding behind it forever.
                        ui.add_space(tray_height + 8.0);
                    });
            });

        self.composer_tray_height = self.composer_tray(ui.ctx(), area);

        self.activity = activity;
        self.streaming = streaming;
        self.reasoning = reasoning;
        match empty_action {
            Some(EmptyChoice::Starter(text)) => self.input = text,
            Some(EmptyChoice::Connect) => {
                let id = self.provider_id.clone();
                self.open_integrations_for(&id);
            }
            None => {}
        }
        // A click on a tool row's file path opens it in the editor.
        if let Some(target) = open_request {
            let path = self.active_project_path().join(&target);
            if path.is_file() {
                self.open_file(path);
            } else {
                self.report_error(format!("can't open {target}"));
            }
        }
    }

    /// The header's context ring and `used · $cost` label. The ring fills with
    /// how full the model's context window is; the label shows the tokens the
    /// model is currently holding and the estimated cost of the conversation.
    fn context_indicator(&self, ui: &mut egui::Ui, panel_rect: egui::Rect) {
        let (used, _, fraction, _) = self.context_usage();
        if used == 0 && self.session_cost <= 0.0 {
            return;
        }
        let mut label = fmt_tokens(used);
        if self.session_cost > 0.0 {
            label.push_str(&format!(" · {}", fmt_cost(self.session_cost)));
        }
        // Right-to-left layout: the label is added first (rightmost); the ring
        // then sits to its left.
        let label_response = ui.label(egui::RichText::new(label).color(theme::MUTED).size(10.5));
        ui.add_space(4.0);
        let (rect, ring_response) =
            ui.allocate_exact_size(egui::vec2(13.0, 13.0), egui::Sense::hover());
        draw_context_ring(ui.painter(), rect, fraction);
        // Hovering the label or the ring opens the breakdown panel; keeping the
        // pointer over the panel holds it open (via the panel rect from the last
        // frame).
        let id = egui::Id::new("context-panel-rect");
        let previous = ui
            .ctx()
            .memory(|memory| memory.data.get_temp::<egui::Rect>(id))
            .unwrap_or(egui::Rect::NOTHING);
        let keeping_open = previous != egui::Rect::NOTHING
            && ui.ctx().input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|pos| previous.expand(6.0).contains(pos))
            });
        if label_response.hovered() || ring_response.hovered() || keeping_open {
            let response = self.context_panel(ui.ctx(), panel_rect, rect.bottom());
            ui.ctx()
                .memory_mut(|memory| memory.data.insert_temp(id, response.rect));
        } else if previous != egui::Rect::NOTHING {
            ui.ctx()
                .memory_mut(|memory| memory.data.insert_temp(id, egui::Rect::NOTHING));
        }
    }

    /// `(used, limit, fraction, price)` for the header's context ring — the
    /// latest request's input size against the model's window, plus its price.
    fn context_usage(&self) -> (u64, u64, f32, Option<(f64, f64)>) {
        let limit = self
            .core
            .config()
            .context_tokens(&self.provider_id, &self.model) as u64;
        // Prefer the live request size; fall back to the last turn's input when a
        // provider doesn't stream per-request usage.
        let used = if self.context_used > 0 {
            self.context_used
        } else {
            self.last_usage.map(|usage| usage.input_tokens).unwrap_or(0)
        };
        let fraction = if limit > 0 {
            (used as f32 / limit as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let price = self
            .core
            .config()
            .model_price(&self.provider_id, &self.model);
        (used, limit, fraction, price)
    }

    /// The panel shown when the header's context ring is hovered: how full the
    /// window is, what the context is spent on (system / conversation / tool
    /// schemas), and the cost estimate. It drops **under the indicator, filling
    /// the chat column**.
    fn context_panel(
        &self,
        ctx: &egui::Context,
        panel_rect: egui::Rect,
        top: f32,
    ) -> egui::Response {
        let (used, limit, fraction, price) = self.context_usage();
        // Fill the chat column, inset a little from its edges.
        let inner = (panel_rect.width() - 16.0 - 20.0).max(160.0);
        egui::Area::new(egui::Id::new("context-panel"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(egui::pos2(panel_rect.left() + 8.0, top + 6.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(inner);
                        ui.set_max_width(inner);
                        ui.label(
                            egui::RichText::new("Context")
                                .strong()
                                .color(theme::TEXT)
                                .size(12.0),
                        );
                        ui.add_space(3.0);
                        let head = if limit > 0 {
                            format!(
                                "{} of {} tokens · {}% full",
                                fmt_tokens(used),
                                fmt_tokens(limit),
                                (fraction * 100.0).round() as u32
                            )
                        } else {
                            format!("{} tokens in context", fmt_tokens(used))
                        };
                        ui.label(egui::RichText::new(head).color(theme::MUTED).size(11.0));
                        ui.add_space(5.0);
                        context_bar(ui, fraction, 240.0);
                        if let Some(estimate) = self.last_estimate {
                            ui.add_space(9.0);
                            ui.label(
                                egui::RichText::new("What it is spent on")
                                    .color(theme::MUTED)
                                    .size(10.5),
                            );
                            ui.add_space(3.0);
                            let total = estimate.total().max(1);
                            for (name, tokens) in context_breakdown(&estimate) {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(name).color(theme::TEXT).size(11.5),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{} · {}%",
                                                    fmt_tokens(tokens),
                                                    tokens * 100 / total
                                                ))
                                                .color(theme::MUTED)
                                                .size(11.0),
                                            );
                                        },
                                    );
                                });
                            }
                        }
                        ui.add_space(9.0);
                        let mut cost = if self.session_cost > 0.0 {
                            format!("~{} this conversation", fmt_cost(self.session_cost))
                        } else {
                            "cost estimate appears after the first turn".to_string()
                        };
                        if let Some((price_in, price_out)) = price {
                            cost.push_str(&format!(
                                " · ${:.2}/M in · ${:.2}/M out",
                                price_in * 1_000_000.0,
                                price_out * 1_000_000.0
                            ));
                        }
                        ui.label(egui::RichText::new(cost).color(theme::MUTED).size(10.5));
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "Rough estimate — the token split assumes ~4 chars/token and \
                                 prices are list estimates.",
                            )
                            .color(theme::MUTED)
                            .size(10.0),
                        );
                    });
            })
            .response
    }

    /// The one-click retry chip shown above the composer after a turn fails.
    /// Returns `true` when clicked.
    fn retry_chip(&mut self, ui: &mut egui::Ui) -> bool {
        let full_reason = self
            .last_turn_error
            .as_deref()
            .map(|err| err.trim_start_matches("error: ").trim().to_string())
            .unwrap_or_else(|| "the last turn failed".to_string());
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
        let fill = if response.hovered() {
            theme::PANEL
        } else {
            theme::PANEL_ALT
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(8), fill);
        let color = if response.hovered() {
            theme::TEXT
        } else {
            theme::MUTED
        };
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            13.0,
            theme::WARN,
            icons::Icon::Refresh,
        );
        // Fit the reason into the row instead of running under the edge.
        let budget = (((rect.width() - 90.0).max(40.0)) / 6.2) as usize;
        ui.painter().text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("Retry · {}", truncate_chars(&full_reason, budget.min(64))),
            egui::FontId::proportional(11.5),
            color,
        );
        let response = if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            response.on_hover_text("Re-run the last turn")
        } else {
            response
        };
        response.clicked()
    }

    /// The composer's floating tray: a rounded, opaque panel pinned to the
    /// bottom of the conversation column that the transcript scrolls behind.
    /// Returns its measured height so the transcript can pad for it.
    fn composer_tray(&mut self, ctx: &egui::Context, area: egui::Rect) -> f32 {
        let width = area.width();
        let mut plan_rect: Option<egui::Rect> = None;
        let mut do_retry = false;
        let response = egui::Area::new(egui::Id::new("agent-composer-tray"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(area.left_bottom())
            .show(ctx, |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(16))
                    .inner_margin(egui::Margin {
                        left: 6,
                        right: 6,
                        top: 12,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        let mut remove_queue = None;
                        for (index, queued) in self.queued.iter().enumerate() {
                            let text = queued.text_content();
                            let text = if text.is_empty() {
                                "[image]".to_string()
                            } else {
                                text
                            };
                            ui.horizontal(|ui| {
                                icons::icon(ui, icons::Icon::List, 13.0, theme::MUTED);
                                ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.5));
                                if icons::icon_button(ui, icons::Icon::Close, 18.0, theme::MUTED)
                                    .clicked()
                                {
                                    remove_queue = Some(index);
                                }
                            });
                        }
                        if let Some(index) = remove_queue {
                            self.queued.remove(index);
                        }
                        // A failed turn gets a one-click retry chip (same slot as
                        // the plan strip, so it only shows when there is no plan
                        // or above it).
                        if !self.busy && self.retry_available {
                            if self.retry_chip(ui) {
                                do_retry = true;
                            }
                            ui.add_space(6.0);
                        }
                        // The task plan sits above the composer, collapsed to one
                        // row; the tray height includes it, so the transcript
                        // reserves room and recent history stays reachable.
                        if !self.plan.is_empty() {
                            plan_rect = Some(self.plan_strip(ui));
                            ui.add_space(6.0);
                        }
                        self.composer(ui, true);
                    });
            });
        if do_retry {
            self.retry_turn();
        }
        if self.plan_open {
            if let Some(rect) = plan_rect {
                self.plan_popup(ctx, rect, width);
            }
        }
        response.response.rect.height()
    }

    /// The collapsed plan row drawn above the composer. Returns its rect so the
    /// expanded popup can be anchored to it.
    fn plan_strip(&mut self, ui: &mut egui::Ui) -> egui::Rect {
        let done = self
            .plan
            .iter()
            .filter(|item| item.status == TaskStatus::Completed)
            .count();
        let total = self.plan.len();
        let running = self
            .plan
            .iter()
            .find(|item| item.status == TaskStatus::InProgress)
            .map(|item| item.display().to_string());
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(8), theme::PANEL_ALT);
        let color = if response.hovered() || self.plan_open {
            theme::TEXT
        } else {
            theme::MUTED
        };
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            13.0,
            color,
            icons::Icon::List,
        );
        let label = match running {
            Some(step) => format!("Plan  {done}/{total} · {}", truncate_chars(&step, 44)),
            None => format!("Plan  {done}/{total}"),
        };
        ui.painter().text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(11.5),
            color,
        );
        icons::paint(
            ui.painter(),
            rect.right_center() - egui::vec2(12.0, 0.0),
            13.0,
            color,
            if self.plan_open {
                icons::Icon::ChevronDown
            } else {
                icons::Icon::ChevronRight
            },
        );
        if response.clicked() {
            self.plan_open = !self.plan_open;
        }
        rect
    }

    /// The expanded plan, floating above the strip like the model picker.
    fn plan_popup(&mut self, ctx: &egui::Context, above: egui::Rect, width: f32) {
        egui::Area::new(egui::Id::new("plan-popup"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(above.left_top() - egui::vec2(0.0, 6.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_max_width((width - 28.0).max(160.0));
                        render_plan(ui, &self.plan);
                    });
            });
    }

    /// A conversation with no file open: centred column, Claude-style.
    fn chat_main(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().min(880.0);
        let side = ((ui.available_width() - width) * 0.5).max(0.0);
        let height = (ui.available_height() - 2.0).max(120.0);
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(10.0);
                    self.agent_body(ui);
                },
            );
        });
    }

    /// The composer used both in the docked panel and on the home screen.
    /// The `@` mention list: project files plus symbols matching the query
    /// typed after `@`. Files come first, then symbols.
    fn mention_results(&mut self) -> Vec<MentionItem> {
        let Some(mention) = self.mention.clone() else {
            return Vec::new();
        };
        let root = self.active_project_path();
        let query = mention.query.trim().to_string();
        let mut items = Vec::new();
        for path in find_files(&root, &query, 12, &self.project_settings.ignore) {
            let rel = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            items.push(MentionItem {
                insert: format!("@{rel}"),
                icon: icons::Icon::for_file(&rel),
                label: rel,
                detail: String::new(),
            });
        }
        // Symbol search needs a little to go on and builds the index on first
        // use, so only look once the user has typed a couple of characters.
        if query.chars().count() >= 2 {
            if self.mention_project.as_deref() != Some(root.as_path()) {
                self.mention_project = Some(root.clone());
                self.mention_symbols = Some(ide_agent::symbols::SymbolIndex::new(root.clone()));
            }
            if let Some(index) = self.mention_symbols.as_mut() {
                for symbol in index.search(&query, None, None, 8) {
                    let path = symbol.path.replace('\\', "/");
                    items.push(MentionItem {
                        insert: format!("@{path}#{}", symbol.name),
                        icon: icons::Icon::for_file(&path),
                        label: symbol.name.clone(),
                        detail: format!("{} · {path}", symbol.kind),
                    });
                }
            }
        }
        items
    }

    /// Refresh the active mention from the composer's caret (called after the
    /// text field lays out each frame). Clears it when the caret leaves a token.
    fn update_mention(&mut self, range: Option<&egui::text::CursorRange>) {
        // Keep the seeded popup steady for the screenshot harness.
        if std::env::var_os("RUSH_DEMO_MENTION").is_some() && self.mention.is_some() {
            return;
        }
        let Some(range) = range else {
            self.mention = None;
            return;
        };
        if range.primary.ccursor.index != range.secondary.ccursor.index {
            self.mention = None;
            return;
        }
        let caret = range.primary.ccursor.index;
        let next = mention_at(&self.input, caret);
        if next.as_ref() != self.mention.as_ref() {
            self.mention_index = 0;
        }
        self.mention = next;
    }

    /// Keyboard control for the mention list. Runs **before** the text field so
    /// Enter/Tab/arrows drive the list instead of inserting text.
    fn mention_keyboard(&mut self, ctx: &egui::Context) {
        let (up, down, accept, close) = ctx.input_mut(|i| {
            let up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            let down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            let accept = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
            let close = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            (up, down, accept, close)
        });
        if close {
            self.mention = None;
            return;
        }
        if !(up || down || accept) {
            return;
        }
        let items = self.mention_results();
        if items.is_empty() {
            return;
        }
        if down {
            self.mention_index = (self.mention_index + 1) % items.len();
        }
        if up {
            self.mention_index = self.mention_index.checked_sub(1).unwrap_or(items.len() - 1);
        }
        if accept {
            self.accept_mention(ctx, &items);
        }
    }

    /// Insert the highlighted mention, replacing the typed token.
    fn accept_mention(&mut self, ctx: &egui::Context, items: &[MentionItem]) {
        let Some(mention) = self.mention.clone() else {
            return;
        };
        if items.is_empty() {
            self.mention = None;
            return;
        }
        let index = self.mention_index.min(items.len() - 1);
        let (text, caret) = apply_mention(&self.input, &mention, &items[index].insert);
        self.input = text;
        self.mention = None;
        self.mention_index = 0;
        if let Some(id) = self.composer_input_id {
            if let Some(mut state) = egui::widgets::text_edit::TextEditState::load(ctx, id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(caret),
                    )));
                state.store(ctx, id);
            }
        }
    }

    /// The floating mention list, anchored just above the composer input.
    fn mention_menu(&mut self, ctx: &egui::Context) {
        if self.mention.is_none() {
            return;
        }
        let Some(anchor) = self.mention_input_rect else {
            return;
        };
        let items = self.mention_results();
        if items.is_empty() {
            return;
        }
        let selected = self.mention_index.min(items.len() - 1);
        let width = 420.0_f32.min(anchor.width().max(260.0));
        let mut chosen: Option<usize> = None;
        egui::Area::new(egui::Id::new("composer-mention"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(anchor.left_top() - egui::vec2(0.0, 6.0))
            .show(ctx, |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for (index, item) in items.iter().enumerate() {
                                    if mention_row(ui, item, index == selected).clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
            });
        if let Some(index) = chosen {
            self.mention_index = index;
            self.accept_mention(ctx, &items);
        }
    }

    fn composer(&mut self, ui: &mut egui::Ui, compact: bool) {
        self.paste_image_if_available(ui.ctx());
        // The mention list owns the keyboard while it is open, so it runs before
        // the text field.
        if self.mention.is_some() {
            self.mention_keyboard(ui.ctx());
        }
        egui::Frame::NONE
            .fill(theme::PANEL_ALT)
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                if !self.attachments.is_empty() {
                    let mut remove: Option<usize> = None;
                    let mut preview: Option<usize> = None;
                    ui.horizontal_wrapped(|ui| {
                        for index in 0..self.attachments.len() {
                            if self.attachments[index].image.is_some() {
                                let label = self.attachments[index].label.clone();
                                let texture = self.attachments[index]
                                    .image
                                    .as_mut()
                                    .and_then(|image| image.texture(ui.ctx()).cloned());
                                ui.allocate_ui_with_layout(
                                    egui::vec2(70.0, 92.0),
                                    egui::Layout::top_down(egui::Align::Center),
                                    |ui| {
                                        if let Some(texture) = texture {
                                            let response = ui.add(
                                                egui::Image::new(&texture)
                                                    .fit_to_exact_size(egui::vec2(62.0, 62.0))
                                                    .corner_radius(egui::CornerRadius::same(8))
                                                    .sense(egui::Sense::click()),
                                            );
                                            if response.clicked() {
                                                preview = Some(index);
                                            }
                                            response.on_hover_text("Click to expand");
                                        }
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            ui.label(
                                                egui::RichText::new(shorten(&label, 9))
                                                    .color(theme::MUTED)
                                                    .size(9.5),
                                            );
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::Close,
                                                12.0,
                                                theme::MUTED,
                                            )
                                            .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                        });
                                    },
                                );
                            } else {
                                let attachment = &self.attachments[index];
                                egui::Frame::NONE
                                    .fill(theme::ELEVATED)
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.label(
                                                egui::RichText::new(&attachment.label)
                                                    .color(theme::MUTED)
                                                    .size(11.0),
                                            );
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::Close,
                                                14.0,
                                                theme::MUTED,
                                            )
                                            .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                        });
                                    });
                            }
                        }
                    });
                    if let Some(index) = remove {
                        self.attachments.remove(index);
                    }
                    if let Some(index) = preview {
                        self.preview = self
                            .attachments
                            .get(index)
                            .and_then(|attachment| attachment.image.clone());
                    }
                    ui.add_space(4.0);
                }
                let input_output = egui::TextEdit::multiline(&mut self.input)
                    .frame(false)
                    // One font, one size across the whole composer. No
                    // placeholder: the field starts empty by default.
                    .font(egui::FontId::proportional(14.0))
                    .text_color(theme::TEXT)
                    .desired_rows(if compact { 2 } else { 3 })
                    .desired_width(f32::INFINITY)
                    .show(ui);
                let input_response = input_output.response;
                self.composer_input_id = Some(input_response.id);
                self.mention_input_rect = Some(input_response.rect);
                self.update_mention(input_output.cursor_range.as_ref());
                if std::env::var_os("RUSH_DEMO_FOCUS_COMPOSER").is_some() {
                    input_response.request_focus();
                }
                ui.add_space(4.0);
                // A fixed-height row so the icon, labels and send button all
                // share one vertical centre (a plain `horizontal` lets the
                // first item ride high until later items grow the row).
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 30.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // Keep the controls close together.
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if icons::icon_button(ui, icons::Icon::Plus, 24.0, theme::MUTED)
                            .on_hover_text("Attach the active file as context")
                            .clicked()
                        {
                            self.attach_active_file();
                        }
                        if icons::icon_button(ui, icons::Icon::Image, 24.0, theme::MUTED)
                            .on_hover_text("Attach an image (or paste one into the message)")
                            .clicked()
                        {
                            self.attach_image_file();
                        }

                        // Model selector: a borderless label that gains a soft
                        // background on hover. No chevron. Truncate it to the
                        // room left after the effort label and send button so it
                        // never pushes them off the tray at small widths.
                        let effort_w = measure_text(ui, self.effort.label(), 14.0) + 16.0;
                        let label_room = (ui.available_width() - effort_w - 28.0 - 24.0).max(48.0);
                        let label = self.model_button_label(label_room, ui);
                        let response =
                            menu_text_button(ui, &label, theme::MUTED, 14.0, self.model_menu_open)
                                .on_hover_text("Choose a model");
                        self.model_button_rect = Some(response.rect);
                        if response.clicked() {
                            self.model_menu_open = !self.model_menu_open;
                            if self.model_menu_open {
                                self.model_query.clear();
                                self.effort_menu_open = false;
                            }
                        }

                        // Reasoning selector: same borderless, hover-highlighted
                        // label. No icon or chevron.
                        let effort = menu_text_button(
                            ui,
                            self.effort.label(),
                            theme::MUTED,
                            14.0,
                            self.effort_menu_open,
                        )
                        .on_hover_text("Reasoning effort");
                        self.effort_button_rect = Some(effort.rect);
                        if effort.clicked() {
                            self.effort_menu_open = !self.effort_menu_open;
                            if self.effort_menu_open {
                                self.model_menu_open = false;
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.busy {
                                if icons::icon_button(ui, icons::Icon::Stop, 24.0, theme::DANGER)
                                    .on_hover_text("Stop (Esc)")
                                    .clicked()
                                {
                                    self.stop_agent();
                                }
                            } else {
                                let enabled = !self.input.trim().is_empty();
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(28.0, 28.0),
                                    egui::Sense::click(),
                                );
                                let bg = if enabled { theme::ACCENT } else { theme::PANEL };
                                ui.painter().circle_filled(rect.center(), 14.0, bg);
                                icons::paint(
                                    ui.painter(),
                                    rect.center(),
                                    15.0,
                                    if enabled { theme::BG } else { theme::MUTED },
                                    icons::Icon::ArrowUp,
                                );
                                if response.clicked() && enabled {
                                    self.send();
                                }
                            }
                        });
                    },
                );
            });
    }

    fn model_button_label(&self, room: f32, ui: &egui::Ui) -> String {
        let full = format!(
            "{} / {}",
            pretty_provider(&self.provider_id),
            short_model(&self.model)
        );
        fit_text(ui, &truncate_chars(&full, 48), room, 14.0)
    }

    /// Models to show for a provider: cached list for the active provider, else
    /// the configured default (plus the current model).
    fn provider_models(&self, provider: &str) -> Vec<String> {
        let mut models = Vec::new();
        if provider == self.provider_id {
            models.extend(self.models.iter().cloned());
            if !self.model.is_empty() && !models.contains(&self.model) {
                models.insert(0, self.model.clone());
            }
        } else if let Some(cached) = self.models_cache.get(provider) {
            models.extend(cached.iter().cloned());
        }
        if let Some(config) = self.core.provider_config(provider) {
            if let Some(default) = &config.default_model {
                if !models.contains(default) {
                    models.push(default.clone());
                }
            }
        }
        models
    }

    fn select_model(&mut self, provider: String, model: String) {
        let changed = self.provider_id != provider;
        self.provider_id = provider.clone();
        self.model = model.clone();
        self.settings_provider = provider.clone();
        self.recent_models
            .retain(|(candidate_provider, candidate_model)| {
                !(candidate_provider == &provider && candidate_model == &model)
            });
        self.recent_models.insert(0, (provider, model));
        self.recent_models.truncate(8);
        if changed {
            self.models.clear();
            self.fetch_models();
        }
        self.status = format!("model: {}", short_model(&self.model));
    }

    /// The reasoning-effort picker: a compact list next to the composer control.
    fn effort_menu(&mut self, ctx: &egui::Context) {
        if !self.effort_menu_open {
            return;
        }
        // Wait for the composer to lay out the control (its rect is set during
        // the same frame, but may be missing on the very first frame).
        let Some(anchor) = self.effort_button_rect else {
            return;
        };

        let mut chosen: Option<Effort> = None;
        let mut close = false;

        // A mild scrim so the popup reads as an overlay; clicking it dismisses.
        let screen = ctx.screen_rect();
        let scrim = egui::Area::new(egui::Id::new("rush-effort-scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::ZERO, theme::SCRIM_MILD);
                response
            });
        if scrim.inner.clicked() {
            close = true;
        }

        let width = 200.0;
        let height = 128.0;
        // Stay next to the composer control; open above it when there is room.
        let x = anchor
            .left()
            .clamp(12.0, (screen.right() - width - 12.0).max(12.0));
        let y = if anchor.top() - height - 8.0 >= 12.0 {
            anchor.top() - height - 8.0
        } else {
            anchor.bottom() + 8.0
        };

        let area = egui::Area::new(egui::Id::new("rush-effort-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(10))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 10],
                        blur: 30,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(140),
                    })
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(width - 16.0);
                        for option in [Effort::Low, Effort::Medium, Effort::High] {
                            if effort_row(ui, option, self.effort == option) {
                                chosen = Some(option);
                            }
                        }
                    });
            });

        let clicked_outside = ctx.input(|i| i.pointer.any_click())
            && ctx
                .input(|i| i.pointer.interact_pos())
                .map(|p| !area.response.rect.contains(p) && !anchor.contains(p))
                .unwrap_or(false);
        if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if let Some(option) = chosen {
            self.effort = option;
            close = true;
        }
        if close {
            self.effort_menu_open = false;
        }
    }

    /// The expanded model picker, anchored just above the composer control.
    fn model_menu(&mut self, ctx: &egui::Context) {
        if !self.model_menu_open {
            return;
        }
        let Some(anchor) = self.model_button_rect else {
            return;
        };
        let screen = ctx.screen_rect();
        let width = 620.0_f32.min(screen.width() - 24.0);
        let height = 430.0_f32.min(screen.height() - 90.0);
        // Sit in the middle of the window rather than next to the composer.
        let x = (screen.center().x - width / 2.0)
            .round()
            .clamp(12.0, (screen.right() - width - 12.0).max(12.0));
        let y = (screen.center().y - height / 2.0)
            .round()
            .clamp(12.0, (screen.bottom() - height - 12.0).max(12.0));

        let mut selected: Option<(String, String)> = None;
        let mut close = false;
        let mut connect = false;
        let mut manage = false;
        // Models the user hid in Manage models never show in this selector.
        let hidden: HashSet<String> = self.core.config().hidden_models.iter().cloned().collect();

        // A mild scrim so the menu reads as an overlay; clicking it dismisses.
        let scrim = egui::Area::new(egui::Id::new("rush-model-scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::ZERO, theme::SCRIM_MILD);
                response
            });
        if scrim.inner.clicked() {
            close = true;
        }

        let area = egui::Area::new(egui::Id::new("rush-model-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(12))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 12],
                        blur: 36,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(140),
                    })
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(width - 24.0);
                        ui.horizontal(|ui| {
                            icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.model_query)
                                    .frame(false)
                                    .hint_text("Search models")
                                    .desired_width(f32::INFINITY),
                            );
                            if icons::icon_button(ui, icons::Icon::Plus, 22.0, theme::MUTED)
                                .on_hover_text("Connect an integration")
                                .clicked()
                            {
                                connect = true;
                            }
                            if icons::icon_button(ui, icons::Icon::Sliders, 22.0, theme::MUTED)
                                .on_hover_text("Manage models")
                                .clicked()
                            {
                                manage = true;
                            }
                        });
                        ui.add_space(4.0);
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .max_height(height - 90.0)
                            .show(ui, |ui| {
                                let query = self.model_query.to_lowercase();
                                let matches = |provider: &str, model: &str| {
                                    !hidden.contains(&format!("{provider}/{model}"))
                                        && (query.is_empty()
                                            || model.to_lowercase().contains(&query)
                                            || provider.to_lowercase().contains(&query)
                                            || pretty_provider(provider)
                                                .to_lowercase()
                                                .contains(&query))
                                };
                                let effort = self.effort.label();

                                let recent: Vec<(String, String)> = self
                                    .recent_models
                                    .iter()
                                    .filter(|(provider, model)| matches(provider, model))
                                    .cloned()
                                    .collect();
                                if !recent.is_empty() {
                                    theme::section_label(ui, "Recent");
                                    for (provider, model) in recent {
                                        let is_selected =
                                            self.provider_id == provider && self.model == model;
                                        if model_row(ui, &provider, &model, is_selected, effort) {
                                            selected = Some((provider, model));
                                        }
                                    }
                                    ui.add_space(8.0);
                                }

                                let providers = self.core.provider_ids();
                                for provider in providers {
                                    let models: Vec<String> = self
                                        .provider_models(&provider)
                                        .into_iter()
                                        .filter(|model| matches(&provider, model))
                                        .collect();
                                    if models.is_empty() {
                                        continue;
                                    }
                                    theme::section_label(ui, &pretty_provider(&provider));
                                    for model in models {
                                        let is_selected =
                                            self.provider_id == provider && self.model == model;
                                        if model_row(ui, &provider, &model, is_selected, effort) {
                                            selected = Some((provider.clone(), model));
                                        }
                                    }
                                    ui.add_space(8.0);
                                }
                            });
                    });
            });

        if let Some(position) = ctx.input(|i| i.pointer.interact_pos()) {
            if ctx.input(|i| i.pointer.any_click())
                && !area.response.rect.contains(position)
                && !anchor.contains(position)
            {
                close = true;
            }
        }

        if let Some((provider, model)) = selected {
            self.select_model(provider, model);
            close = true;
        }
        if connect {
            // Open the Integrations manager (connect a provider).
            self.show_integrations = true;
            self.integrations_query.clear();
            self.connect_provider = None;
            close = true;
        }
        if manage {
            // Open the Manage-models manager (show/hide models).
            self.show_model_manager = true;
            self.manage_query.clear();
            self.fetch_all_models();
            close = true;
        }
        if close {
            self.model_menu_open = false;
        }
    }

    /// Claude-style welcome shown when nothing is open and there is no history.
    /// The empty chat's welcome: just the composer, docked near the bottom.
    fn home_panel(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let width = (area.width() - 32.0).clamp(320.0, 720.0);
        egui::Area::new(egui::Id::new("welcome-composer-tray"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(egui::pos2(area.center().x, area.bottom() - 12.0))
            .show(ui.ctx(), |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(16))
                    .inner_margin(egui::Margin {
                        left: 6,
                        right: 6,
                        top: 12,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        self.composer(ui, false);
                    });
            });
    }

    /// Path of the active file, relative to the project root.
    fn breadcrumb(&self, ui: &mut egui::Ui, index: usize) {
        let path = &self.files[index].path;
        let root = self.active_project_path();
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let mut parts: Vec<String> = rel
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        if parts.len() > 5 {
            let keep = parts.len() - 4;
            parts.drain(..keep);
            parts.insert(0, "…".to_string());
        }

        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Folder, 12.0, theme::MUTED);
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    ui.label(egui::RichText::new("/").color(theme::BORDER).size(10.5));
                }
                let last = i + 1 == parts.len();
                ui.label(egui::RichText::new(part).size(10.5).color(if last {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
            }
        });
    }

    /// The Home surface: a search bar over a projects rail and the session list.
    fn home_dashboard(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let content = (available.x - 88.0).clamp(600.0, 1080.0);
        let side = ((available.x - content) * 0.5).max(0.0);
        let rail = 258.0;
        let gap = 40.0;
        let region = (content - rail - gap).max(220.0);

        let folder = self
            .active_project
            .and_then(|id| {
                self.core
                    .config()
                    .projects
                    .iter()
                    .find(|project| project.id == id)
                    .map(|project| project.name.clone())
            })
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
            })
            .unwrap_or_else(|| "sessions".into());
        let search_hint = format!("Search sessions in {folder}");

        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(content, available.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(24.0);

                    // The search bar sits above the columns, aligned with the
                    // session list to the right of the projects rail.
                    ui.horizontal(|ui| {
                        ui.add_space(rail + gap);
                        egui::Frame::NONE
                            .fill(theme::PANEL)
                            .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::symmetric(12, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(region - 24.0);
                                ui.horizontal(|ui| {
                                    icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                                    let response = ui.add(
                                        egui::TextEdit::singleline(&mut self.home_query)
                                            .frame(false)
                                            .hint_text(search_hint.clone())
                                            .desired_width(f32::INFINITY),
                                    );
                                    if response.changed() {
                                        self.home_extra = 0;
                                    }
                                });
                            });
                    });

                    ui.add_space(26.0);

                    ui.horizontal_top(|ui| {
                        // Projects rail.
                        ui.allocate_ui_with_layout(
                            egui::vec2(rail, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("Projects")
                                            .color(theme::MUTED)
                                            .size(12.0),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::FolderPlus,
                                                20.0,
                                                theme::MUTED,
                                            )
                                            .on_hover_text("New project")
                                            .clicked()
                                            {
                                                self.new_project();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);

                                let mut projects = self.core.config().projects.clone();
                                sort_recent(&mut projects);
                                let mut chosen = None;
                                for project in projects {
                                    let selected = self.active_project == Some(project.id);
                                    let (rect, response) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 30.0),
                                        egui::Sense::click(),
                                    );
                                    if selected || response.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            egui::CornerRadius::same(7),
                                            if selected {
                                                theme::ELEVATED
                                            } else {
                                                theme::PANEL
                                            },
                                        );
                                    }
                                    letter_badge(
                                        ui.painter(),
                                        egui::pos2(rect.left() + 16.0, rect.center().y),
                                        &first_letter(&project.name),
                                        project_color(&project.name),
                                    );
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 34.0, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        &project.name,
                                        egui::FontId::proportional(12.5),
                                        theme::TEXT,
                                    );
                                    if response.clicked() {
                                        chosen = Some(project.id);
                                    }
                                }
                                if let Some(id) = chosen {
                                    self.select_project(id);
                                }

                                ui.add_space(18.0);
                                if home_action(ui, icons::Icon::Gear, "Settings") {
                                    self.show_settings = true;
                                }
                                if home_action(ui, icons::Icon::Help, "Help") {
                                    self.show_help = true;
                                }
                            },
                        );

                        ui.add_space(gap);

                        // Sessions.
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("Today").color(theme::MUTED).size(12.0),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ghost_button(ui, icons::Icon::Edit, "New session") {
                                                self.new_session_from_home();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(8.0);

                                let query = self.home_query.to_lowercase();
                                let mut opened: Option<ide_core::Session> = None;
                                if let Some(project_id) = self.active_project {
                                    let (letter, color) = self
                                        .core
                                        .config()
                                        .projects
                                        .iter()
                                        .find(|project| project.id == project_id)
                                        .map(|project| {
                                            (
                                                first_letter(&project.name),
                                                project_color(&project.name),
                                            )
                                        })
                                        .unwrap_or_else(|| ("?".into(), theme::MUTED));
                                    // FTS-backed when the SQLite store is present:
                                    // resolve the matching ids, then keep that order.
                                    let matched: Option<HashSet<SessionId>> = if query.is_empty() {
                                        None
                                    } else {
                                        Some(
                                            self.core
                                                .search_sessions(project_id, &query)
                                                .into_iter()
                                                .collect(),
                                        )
                                    };
                                    let sessions: Vec<ide_core::Session> = self
                                        .core
                                        .sessions(project_id)
                                        .iter()
                                        .filter(|session| {
                                            matched
                                                .as_ref()
                                                .is_none_or(|set| set.contains(&session.id))
                                        })
                                        .cloned()
                                        .collect();
                                    let loading = self.project_loading == Some(project_id);
                                    if loading {
                                        ui.horizontal(|ui| {
                                            ui.add(egui::Spinner::new().size(12.0));
                                            ui.label(
                                                egui::RichText::new("Loading sessions…")
                                                    .color(theme::MUTED)
                                                    .size(12.0),
                                            );
                                        });
                                        ui.add_space(6.0);
                                    }
                                    if sessions.is_empty() && !loading {
                                        ui.label(
                                            egui::RichText::new("No sessions yet")
                                                .color(theme::MUTED)
                                                .size(12.0),
                                        );
                                    }
                                    // Render at most HOME_PAGE rows per page so a
                                    // huge history doesn't build thousands of rows
                                    // every frame; "Show more" reveals the next page.
                                    const HOME_PAGE: usize = 50;
                                    let shown = HOME_PAGE + self.home_extra;
                                    let total = sessions.len();
                                    for session in sessions.into_iter().take(shown) {
                                        let selected = self.session_id == Some(session.id);
                                        let (rect, response) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), 34.0),
                                            egui::Sense::click(),
                                        );
                                        if selected || response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                egui::CornerRadius::same(7),
                                                if selected {
                                                    theme::ELEVATED
                                                } else {
                                                    theme::PANEL
                                                },
                                            );
                                        }
                                        letter_badge(
                                            ui.painter(),
                                            egui::pos2(rect.left() + 16.0, rect.center().y),
                                            &letter,
                                            color,
                                        );
                                        ui.painter().text(
                                            egui::pos2(rect.left() + 34.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            truncate_chars(&session.title, 64),
                                            egui::FontId::proportional(12.5),
                                            theme::TEXT,
                                        );
                                        if response.clicked() {
                                            opened = Some(session);
                                        }
                                    }
                                    if total > shown
                                        && ghost_button(
                                            ui,
                                            icons::Icon::ChevronDown,
                                            &format!("Show {} more", total - shown),
                                        )
                                    {
                                        self.home_extra += HOME_PAGE;
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new("Open a project to see its sessions")
                                            .color(theme::MUTED)
                                            .size(12.0),
                                    );
                                }
                                if let Some(session) = opened {
                                    self.resume_session(session);
                                }
                            },
                        );
                    });
                },
            );
        });
    }

    fn select_project(&mut self, id: ProjectId) {
        self.active_project = Some(id);
        if let Some(project) = self.core.config().projects.iter().find(|p| p.id == id) {
            self.project_path = project.path.display().to_string();
        }
        // Never block the UI on SQLite or `git`: load both in the background and
        // paint a "Loading sessions…" row until the worker reports back.
        self.git = None;
        self.git_remote = None;
        self.refresh_git();
        self.start_project_load(id);
        self.ensure_lsp();
        self.status = "loading project…".into();
    }

    /// Read a project's session metadata on a worker thread. Opening the SQLite
    /// store inline was the source of the Home-project freeze.
    fn start_project_load(&mut self, id: ProjectId) {
        let root = self.core.sessions_root().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        self.project_load_rx = Some(rx);
        self.project_loading = Some(id);
        std::thread::spawn(move || {
            let sessions = ide_app::load_sessions_snapshot(&root, id);
            let _ = tx.send(ProjectLoad {
                project: id,
                sessions,
            });
        });
    }

    /// Apply a finished background project load.
    fn poll_project_load(&mut self) {
        let Some(rx) = &self.project_load_rx else {
            return;
        };
        let received = match rx.try_recv() {
            Ok(load) => Some(load),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        self.project_load_rx = None;
        if let Some(load) = received {
            self.core.set_sessions(load.project, load.sessions);
            if self.active_project == Some(load.project) {
                self.project_loading = None;
                self.status = "project selected".into();
            }
        } else {
            self.project_loading = None;
        }
    }

    /// Capture the current tools-side state for the active chat.
    fn snapshot_workspace(&self) -> ChatWorkspace {
        ChatWorkspace {
            show_extras: self.show_extras,
            extra_tabs: self.extra_tabs.clone(),
            active_extra: self.active_extra,
            files: self.files.clone(),
            active_file: self.active_file,
            cursor: self.cursor,
            pending_goto_line: self.pending_goto_line,
            expanded_dirs: self.expanded_dirs.clone(),
            search_query: self.search_query.clone(),
            search_case: self.search_case,
            search_results: self.search_results.clone(),
            terminal_scroll: self.terminal_scroll,
            plan: self.plan.clone(),
            session_cost: self.session_cost,
            context_used: self.context_used,
        }
    }

    fn adopt_workspace(&mut self, workspace: ChatWorkspace) {
        self.show_extras = workspace.show_extras;
        self.extra_tabs = workspace.extra_tabs;
        self.active_extra = workspace.active_extra;
        self.files = workspace.files;
        self.active_file = workspace.active_file;
        self.cursor = workspace.cursor;
        self.pending_goto_line = workspace.pending_goto_line;
        self.expanded_dirs = workspace.expanded_dirs;
        self.search_query = workspace.search_query;
        self.search_case = workspace.search_case;
        self.search_results = workspace.search_results;
        self.terminal_scroll = workspace.terminal_scroll;
        self.plan = workspace.plan;
        self.session_cost = workspace.session_cost;
        self.context_used = workspace.context_used;
    }

    /// The kind of the active tools tab, if any.
    fn active_tool_tab(&self) -> Option<SidebarTab> {
        self.active_extra
            .and_then(|index| self.extra_tabs.get(index))
            .map(|tab| tab.kind)
    }

    /// Bring a tool forward: focus an existing tab of that kind, reuse the blank
    /// tab you are looking at, or open a new one.
    fn open_tool_tab(&mut self, kind: SidebarTab) {
        self.show_extras = true;
        if let Some(index) = self.extra_tabs.iter().position(|tab| tab.kind == kind) {
            self.active_extra = Some(index);
        } else if let Some(index) = self.active_extra.filter(|index| {
            self.extra_tabs.get(*index).map(|tab| tab.kind) == Some(SidebarTab::New)
        }) {
            self.extra_tabs[index].kind = kind;
            self.extra_tabs[index].title = kind.title().to_string();
        } else {
            self.extra_tabs.push(ToolTab::new(kind));
            self.active_extra = Some(self.extra_tabs.len() - 1);
        }
    }

    /// Bring the file explorer forward in the right panel (opening it if
    /// needed), so a freshly opened file has its tree on screen.
    fn focus_explorer(&mut self) {
        self.open_tool_tab(SidebarTab::Files);
    }

    /// Expand every folder that contains `path`, so the explorer reveals it.
    fn reveal_path(&mut self, path: &Path) {
        let root = self.active_project_path();
        let mut current = path.parent();
        while let Some(dir) = current {
            if !dir.starts_with(&root) {
                break;
            }
            self.expanded_dirs.insert(dir.to_path_buf());
            if dir == root {
                break;
            }
            current = dir.parent();
        }
    }

    fn close_tool_tab(&mut self, index: usize) {
        if index >= self.extra_tabs.len() {
            return;
        }
        self.extra_tabs.remove(index);
        self.active_extra = match self.active_extra {
            Some(active) if active == index => {
                if self.extra_tabs.is_empty() {
                    None
                } else {
                    Some(active.min(self.extra_tabs.len() - 1))
                }
            }
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        // No tabs left: the panel has nothing to show, so close it.
        if self.extra_tabs.is_empty() {
            self.show_extras = false;
        }
    }

    /// Make sure `id` has a tab in the top bar.
    fn ensure_open_chat(&mut self, id: SessionId) {
        if !self.open_chats.contains(&id) {
            self.open_chats.push(id);
        }
        // Keep the strip bounded; sessions themselves are never removed.
        while self.open_chats.len() > 8 {
            let victim = self
                .open_chats
                .iter()
                .position(|open| Some(*open) != self.session_id)
                .unwrap_or(0);
            self.open_chats.remove(victim);
        }
    }

    /// Close a chat tab. The session is kept on disk (still on Home); the
    /// active tab moves to a neighbour, and closing the last one returns Home.
    fn close_chat(&mut self, id: SessionId) {
        let Some(index) = self.open_chats.iter().position(|open| *open == id) else {
            return;
        };
        self.open_chats.remove(index);
        if self.session_id == Some(id) {
            let next = self
                .open_chats
                .get(index.saturating_sub(1))
                .or_else(|| self.open_chats.get(index))
                .copied();
            if let Some(next) = next {
                if let Some(session) = self.find_session_in_cache(next) {
                    self.resume_session(session);
                    return;
                }
            }
            self.session_id = None;
            self.chat.clear();
            self.show_home = true;
        }
    }

    /// Save the current chat's tools-side state and load `id`'s. The terminal
    /// shell (if any) is parked and swapped alongside, so each chat keeps its
    /// own editor, searches and shell.
    fn switch_to_session(&mut self, id: SessionId) {
        if let Some(previous) = self.session_id {
            if previous != id {
                self.workspaces.insert(previous, self.snapshot_workspace());
                if let Some(terminal) = self.terminal.take() {
                    self.terminals.insert(previous, terminal);
                }
            }
        }
        self.session_id = Some(id);
        // Token usage is per turn; don't show another chat's numbers.
        self.last_usage = None;
        let workspace = self
            .workspaces
            .remove(&id)
            .unwrap_or_else(ChatWorkspace::fresh);
        self.adopt_workspace(workspace);
        self.terminal = self.terminals.remove(&id);
    }

    fn resume_session(&mut self, session: ide_core::Session) {
        // An open chat tab can belong to another project; follow it so the
        // editor/budget/git context matches the chat.
        if self.active_project != Some(session.project_id) {
            self.select_project(session.project_id);
        }
        let session = self
            .load_full_session(session.project_id, session.id)
            .unwrap_or(session);
        self.switch_to_session(session.id);
        self.ensure_open_chat(session.id);
        self.plan = plan_from_history(&session.messages);
        self.chat = session.messages;
        self.status = format!("resumed “{}”", session.title);
        self.show_home = false;
    }

    fn new_session_from_home(&mut self) {
        let project = self.active_project.or_else(|| {
            self.core
                .config()
                .projects
                .iter()
                .max_by_key(|project| project.last_opened_ms)
                .map(|project| project.id)
        });
        let Some(project) = project else {
            self.report_error("open a project first");
            return;
        };
        self.active_project = Some(project);
        let Some(session) = self.new_session(project, "New session") else {
            return;
        };
        self.switch_to_session(session.id);
        self.ensure_open_chat(session.id);
        self.chat.clear();
        // A new chat is an explicit "converse" action: make sure its panel is
        // visible (when a file is open it lives on the left).
        self.show_chat_panel = true;
        self.show_home = false;
        self.status = "new session".into();
    }

    /// Dev-only gallery: every icon rendered large side by side so the shapes
    /// can be reviewed (`RUSH_DEMO_ICONS`).
    fn icons_gallery(&self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG))
            .show(ctx, |ui| {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("Icon set")
                            .font(theme::serif(22.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new("every glyph at 128px")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                });
                ui.add_space(10.0);
                for chunk in icons::Icon::ALL.chunks(6) {
                    ui.horizontal(|ui| {
                        for &icon in chunk {
                            ui.add_space(8.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(200.0, 150.0),
                                egui::Layout::top_down(egui::Align::Center),
                                |ui| {
                                    ui.add_space(6.0);
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(128.0, 128.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint(
                                        ui.painter(),
                                        rect.center(),
                                        128.0,
                                        theme::TEXT,
                                        icon,
                                    );
                                    ui.label(
                                        egui::RichText::new(icon.name())
                                            .size(11.5)
                                            .color(theme::MUTED),
                                    );
                                },
                            );
                        }
                    });
                }
            });
    }

    /// A dismissible error pill pinned to the bottom-left corner. It fades and
    /// then dismisses itself after [`TOAST_LIFETIME`].
    fn toast_pill(&mut self, ctx: &egui::Context) {
        let (message, age, sticky, kind) = match self.toast.as_ref() {
            Some(toast) => (
                toast.message.clone(),
                toast.born.elapsed().as_secs_f32(),
                toast.sticky,
                toast.kind,
            ),
            None => return,
        };
        let lifetime = if kind == ToastKind::Success {
            4.0
        } else {
            TOAST_LIFETIME
        };
        if !sticky && age >= lifetime {
            self.toast = None;
            return;
        }
        let (accent, icon) = match kind {
            ToastKind::Error => (theme::DANGER, icons::Icon::Alert),
            ToastKind::Success => (theme::SYN_STRING, icons::Icon::Check),
        };

        // Fade out over the last half second.
        let alpha = if sticky {
            1.0
        } else {
            ((lifetime - age) / 0.5).clamp(0.0, 1.0)
        };
        // Keep the clock ticking so the fade and self-dismiss actually run.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));

        let mut dismiss = false;
        egui::Area::new(egui::Id::new("toast-pill"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(16.0, -16.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL_ALT.gamma_multiply(alpha))
                    .stroke(egui::Stroke::new(1.0_f32, accent.gamma_multiply(alpha)))
                    .corner_radius(egui::CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: egui::Color32::from_black_alpha((150.0 * alpha) as u8),
                    })
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_max_width(430.0);
                        ui.horizontal(|ui| {
                            icons::icon(ui, icon, icons::GLYPH, accent.gamma_multiply(alpha));
                            ui.label(
                                egui::RichText::new(&message)
                                    .size(12.5)
                                    .color(theme::TEXT.gamma_multiply(alpha)),
                            );
                            if icons::icon_button(
                                ui,
                                icons::Icon::Close,
                                22.0,
                                theme::MUTED.gamma_multiply(alpha),
                            )
                            .on_hover_text("Dismiss")
                            .clicked()
                            {
                                dismiss = true;
                            }
                        });
                    });
            });
        if dismiss {
            self.toast = None;
        }
    }

    /// First-run (and re-openable) agent setup: project code map, tools/MCP and
    /// conversation memory. Every choice stays available in Settings.
    /// Full-window agent setup: explanations + confirmations on the left,
    /// worked examples on the right. Shown on first use (and from Settings or
    /// the palette); it is a page, not a dialog, so it can span the window.
    /// Full-window agent setup: an explanation/confirmation panel on the left
    /// and a preview panel on the right. Shown on first use (and re-openable
    /// from Settings or the palette); it renders as two full-height cards.
    /// Full-window agent setup wizard. Each feature gets its own two-panel
    /// page: preview/examples on the left, explanation + confirmation on the
    /// right, with Back/Next (or Done) and three step pills at the bottom.
    /// Full-window agent setup wizard. Steps are ordered Code map → Memory →
    /// Tools & MCP (tools always last), each a two-panel page: illustration on
    /// the left, explanation + inline configuration on the right. Progress is
    /// persisted (`UiPrefs::agent_setup_step`) so leaving and reopening resumes.
    fn agent_setup_page(&mut self, ui: &mut egui::Ui) {
        let mut prefs = self.core.config().ui.clone();
        let snapshot = prefs.clone();
        let step = self.agent_setup_step.min(2);
        let tools = self.core.agent_tools();
        let mut permissions = self.core.config().tool_permissions.clone();
        let permissions_snapshot = permissions.clone();
        let mut tools_open = self.setup_tools_open;

        let avail = ui.available_size();
        let gap = 16.0;
        let footer_h = 58.0;
        let panel_h = (avail.y - footer_h).max(200.0);
        // Two panels + the explicit gap + egui's item spacing around it.
        let spacing = ui.spacing().item_spacing.x;
        let panel_w = ((avail.x - gap - spacing) / 2.0).max(300.0);

        let mut nav = SetupNav::default();
        let art = self.onboarding_art.texture(ui.ctx(), step);
        ui.horizontal_top(|ui| {
            setup_preview_panel(ui, step, panel_w - 48.0, panel_h - 48.0, art.as_ref());
            ui.add_space(gap);
            nav = setup_confirm_panel(
                ui,
                step,
                panel_w - 48.0,
                panel_h - 48.0,
                &mut prefs,
                &tools,
                &mut permissions,
                &mut tools_open,
            );
        });
        self.setup_tools_open = tools_open;

        ui.add_space(6.0);
        if let Some(step) = setup_pager(ui, step) {
            self.agent_setup_step = step;
        }
        if nav.back {
            self.agent_setup_step = self.agent_setup_step.saturating_sub(1);
        }
        if nav.next {
            self.agent_setup_step = (self.agent_setup_step + 1).min(2);
        }
        if nav.done {
            self.agent_setup_step = 0;
        }
        prefs.agent_setup_step = self.agent_setup_step as u32;
        if nav.done || nav.skip {
            prefs.agent_setup_seen = true;
        }

        if permissions != permissions_snapshot {
            self.core.config_mut().tool_permissions = permissions;
            self.save_config();
        }
        if prefs != snapshot {
            self.core.config_mut().ui = prefs;
            self.save_config();
        }
        if nav.done || nav.skip {
            self.show_agent_setup = false;
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        // Mirror the live (possibly rebound) keys instead of a hardcoded subset.
        let palette = pretty_keys(&self.binding("palette"));
        let save = pretty_keys(&self.binding("save"));
        let close = pretty_keys(&self.binding("close"));
        let find = pretty_keys(&self.binding("find"));
        let send = pretty_keys(&self.binding("send"));
        let terminal = pretty_keys(&self.binding("terminal"));
        // The reference fills this height; the scroll area only kicks in if the
        // window is shorter than it (the modal's centre anchor reports only the
        // first frame's height, so the region is sized explicitly).
        let list_height = (ctx.screen_rect().height() * 0.56).clamp(240.0, 520.0);

        let dismiss = modal(ctx, "help", "Help", 600.0, |ui| {
            ui.label(
                egui::RichText::new(
                    "Chat with the agent on the left, edit in the centre, and open tools on \
                     the right. Shift+Tab switches Plan / Ask / Auto; Esc stops a running turn.",
                )
                .color(theme::MUTED)
                .size(12.0),
            );
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), list_height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.columns(2, |cols| {
                                help_section(
                                    &mut cols[0],
                                    "Getting around",
                                    &[
                                        (palette.as_str(), "Command palette"),
                                        (save.as_str(), "Save file"),
                                        (close.as_str(), "Close file"),
                                        (find.as_str(), "Find in file"),
                                        ("Ctrl+T", "Search workspace symbols"),
                                    ],
                                );
                                help_section(
                                    &mut cols[0],
                                    "Agent",
                                    &[
                                        (send.as_str(), "Send message"),
                                        ("Esc", "Stop / dismiss"),
                                        ("Shift+Tab", "Cycle Plan / Ask / Auto"),
                                    ],
                                );
                                help_section(
                                    &mut cols[0],
                                    "Panels & tools",
                                    &[
                                        ("Ctrl+Alt+R", "Diff / review"),
                                        ("Ctrl+Alt+B", "Browser"),
                                        (terminal.as_str(), "Terminal"),
                                        ("Ctrl+Alt+E", "Explorer"),
                                        ("Ctrl+Alt+M", "Memory graph"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Code navigation",
                                    &[
                                        ("F12", "Go to definition"),
                                        ("Ctrl+F12", "Type definition"),
                                        ("Ctrl+Shift+F12", "Implementation"),
                                        ("Shift+F12", "Find references"),
                                        ("Ctrl+.", "Code actions / quick fix"),
                                        ("Ctrl+Space", "Completion"),
                                        ("Ctrl+Shift+Space", "Signature help"),
                                        ("Ctrl+Alt+H", "Hover"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Editing",
                                    &[
                                        ("F2", "Rename symbol"),
                                        ("Shift+Alt+F", "Format document"),
                                        ("Ctrl+Alt+Down", "Add cursor below"),
                                        ("Ctrl+Alt+Up", "Add cursor above"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Tips",
                                    &[
                                        ("@", "Reference a file or symbol"),
                                        ("+", "Attach the open file"),
                                    ],
                                );
                            });
                        });
                },
            );
        });
        if dismiss {
            self.show_help = false;
        }
    }

    /// The main surface: the agent conversation. The tools live in the right
    /// "extras" panel, so this is always where you talk to the agent — or the
    /// home dashboard, or the welcome/composer when there is no history yet.
    fn main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 8,
                        top: 8,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                if self.show_settings {
                    // Settings is its own full-window surface, no chat card.
                    self.settings_page(ui);
                    return;
                }
                if self.show_agent_setup {
                    // Onboarding is a full page too: text/confirmations left,
                    // examples right.
                    self.agent_setup_page(ui);
                    return;
                }
                // The whole main surface is one rounded, flat card that fills
                // the background area — the transcript and composer live on it.
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(ui.available_height());
                        if self.show_home {
                            self.home_dashboard(ui);
                            return;
                        }
                        // The editor owns the centre whenever a file is open;
                        // the agent chat sits in a panel on the left.
                        if self.active_file.is_some() {
                            self.editor_content(ui);
                            return;
                        }
                        if self.chat.is_empty() && !self.busy {
                            self.home_panel(ui);
                        } else {
                            self.chat_main(ui);
                        }
                    });
            });
    }

    /// Open the Integrations manager, focused on connecting `id` when it is a
    /// known service (otherwise the list).
    fn open_integrations_for(&mut self, id: &str) {
        self.show_integrations = true;
        self.integrations_query.clear();
        self.settings_provider = id.to_string();
        if let Some(integration) = find_integration(id) {
            self.connect_key = self
                .core
                .provider_config(id)
                .and_then(|provider| {
                    provider
                        .accounts
                        .first()
                        .and_then(|account| account.api_key.clone())
                })
                .unwrap_or_default();
            self.connect_provider = Some(integration.id.to_string());
        } else {
            self.connect_provider = None;
        }
    }

    /// The Integrations manager: connect providers (API-key env vars).
    fn integrations_modal(&mut self, ctx: &egui::Context) {
        if !self.show_integrations {
            return;
        }
        let width = 660.0_f32.min(ctx.screen_rect().width() - 48.0);

        // Sub-view: connect one provider.
        if let Some(id) = self.connect_provider.clone() {
            let integration = find_integration(&id);
            let name = integration
                .map(|i| i.name.to_string())
                .unwrap_or_else(|| pretty_provider(&id));
            let env_name = self.core.provider_config(&id).and_then(|provider| {
                provider
                    .accounts
                    .first()
                    .and_then(|account| account.api_key_env.clone())
            });
            let connected = self
                .core
                .provider_config(&id)
                .map(|provider| !provider.accounts.is_empty())
                .unwrap_or(false);
            let mut back = false;
            let mut connect = false;
            let mut test = false;
            let mut manage = false;
            let title = format!("Connect {name}");
            let closed = modal(ctx, "integrations-connect", &title, width, |ui| {
                ui.label(
                    egui::RichText::new(format!("Connect {name} to use its models in the agent."))
                        .color(theme::MUTED)
                        .size(11.5),
                );
                ui.add_space(12.0);
                ui.label(egui::RichText::new("API key").strong().size(12.5));
                ui.add(
                    egui::TextEdit::singleline(&mut self.connect_key)
                        .password(true)
                        .hint_text("Paste your API key")
                        .desired_width(f32::INFINITY),
                );
                match &env_name {
                    Some(env) => ui.label(
                        egui::RichText::new(format!(
                            "Currently using {env} from your environment. Paste a key to replace it."
                        ))
                        .color(theme::MUTED)
                        .size(10.5),
                    ),
                    None => ui.label(
                        egui::RichText::new(
                            "Stored in your local config and sent only to this provider.",
                        )
                        .color(theme::MUTED)
                        .size(10.5),
                    ),
                };
                ui.add_space(12.0);
                if connected {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Test connection").clicked() {
                            test = true;
                        }
                        if let Some((probe_provider, result)) = &self.probe_status {
                            if probe_provider == &id {
                                ui.label(
                                    egui::RichText::new(result).color(theme::MUTED).size(11.5),
                                );
                            }
                        }
                    });
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("Back").clicked() {
                        back = true;
                    }
                    if connected && ui.button("Manage models").clicked() {
                        manage = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if connected { "Save" } else { "Connect" };
                        if ui.button(label).clicked() {
                            connect = true;
                        }
                    });
                });
            });
            if manage {
                self.show_integrations = false;
                self.show_model_manager = true;
                self.fetch_all_models();
            } else if connect {
                self.connect_integration(&id, self.connect_key.clone());
                self.show_integrations = false;
                self.show_model_manager = true;
                self.fetch_all_models();
            } else if test {
                self.settings_provider = id.clone();
                self.start_probe();
            } else if back {
                self.connect_provider = None;
            } else if closed {
                self.connect_provider = None;
                self.show_integrations = false;
            }
            return;
        }

        // List view.
        let providers = self.core.config().providers.clone();
        let mut open_connect: Option<String> = None;
        let close = modal(ctx, "integrations", "Integrations", width, |ui| {
            ui.label(
                egui::RichText::new("Connect services so the agent can use them.")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                ui.add(
                    egui::TextEdit::singleline(&mut self.integrations_query)
                        .frame(false)
                        .hint_text("Search")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.add_space(4.0);
            ui.separator();
            let q = self.integrations_query.to_lowercase();
            let hit = |name: &str, id: &str| {
                q.is_empty() || name.to_lowercase().contains(&q) || id.to_lowercase().contains(&q)
            };
            let connected_ids: HashSet<String> = providers
                .iter()
                .filter(|p| !p.accounts.is_empty())
                .map(|p| p.id.clone())
                .collect();

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .min_scrolled_height(430.0)
                .max_height(560.0)
                .show(ui, |ui| {
                    let connected: Vec<&ProviderConfig> = providers
                        .iter()
                        .filter(|p| !p.accounts.is_empty())
                        .collect();
                    if !connected.is_empty() {
                        theme::section_label(ui, "Connected");
                        for provider in connected {
                            let name = integration_name(&provider.id);
                            if !hit(&name, &provider.id) {
                                continue;
                            }
                            let badge = match provider.accounts.first() {
                                Some(account) if account.api_key.is_some() => "API key".to_string(),
                                Some(account) => account
                                    .api_key_env
                                    .as_deref()
                                    .filter(|env| !env.is_empty())
                                    .map(|env| format!("${env}"))
                                    .unwrap_or_default(),
                                None => String::new(),
                            };
                            if integration_row(ui, &name, &badge) {
                                open_connect = Some(provider.id.clone());
                            }
                        }
                        ui.add_space(10.0);
                    }

                    for (section, label) in [
                        (IntegrationSection::Popular, "Popular"),
                        (IntegrationSection::Service, "Services"),
                    ] {
                        let rows: Vec<&Integration> = INTEGRATIONS
                            .iter()
                            .filter(|i| {
                                i.section == section
                                    && !connected_ids.contains(i.id)
                                    && hit(i.name, i.id)
                            })
                            .collect();
                        if rows.is_empty() {
                            continue;
                        }
                        theme::section_label(ui, label);
                        for integration in rows {
                            if integration_row(ui, integration.name, "") {
                                open_connect = Some(integration.id.to_string());
                            }
                        }
                        ui.add_space(10.0);
                    }
                });
        });
        if close {
            self.show_integrations = false;
        }
        if let Some(id) = open_connect {
            self.connect_key.clear();
            self.open_integrations_for(&id);
        }
    }

    /// Connect a catalog integration by storing the pasted API key inline.
    fn connect_integration(&mut self, id: &str, key: String) {
        let key = key.trim().to_string();
        let integration = find_integration(id);
        let existing_key = self
            .core
            .provider_config(id)
            .map(|provider| {
                provider
                    .accounts
                    .iter()
                    .any(|account| account.resolve_api_key().is_some())
            })
            .unwrap_or(false);
        if key.is_empty() && !existing_key {
            self.report_error("Paste your API key to connect this provider");
            return;
        }
        {
            let cfg = self.core.config_mut();
            if let Some(provider) = cfg.providers.iter_mut().find(|p| p.id == id) {
                if let Some(account) = provider.accounts.first_mut() {
                    if !key.is_empty() {
                        account.api_key = Some(key.clone());
                        account.api_key_env = None;
                    }
                } else {
                    let label = integration.map(|i| i.name).unwrap_or(id);
                    provider
                        .accounts
                        .push(AccountConfig::with_key(label, key.clone()));
                }
            } else if let Some(i) = integration {
                let mut provider = ProviderConfig::new(i.id, i.kind);
                provider.base_url = Some(i.base_url.to_string());
                provider.default_model = Some(i.default_model.to_string());
                provider.rotation = RotationStrategy::Sticky;
                provider
                    .accounts
                    .push(AccountConfig::with_key(i.name, key.clone()));
                cfg.providers.push(provider);
            } else {
                // Never silently drop a key: report that the provider is unknown.
                self.report_error(format!("Unknown provider `{id}` — cannot connect it"));
                return;
            }
        }
        self.save_config();
        self.core.reload_providers();
        self.settings_provider = id.to_string();
        self.connect_provider = None;
        let name = integration.map(|i| i.name).unwrap_or(id);
        self.status = format!("connected {name}");
        self.report_success(format!("Connected {name}"));
        // Make it the active provider so its models load into the selector.
        self.provider_id = id.to_string();
        if let Some(default) = integration.map(|i| i.default_model.to_string()) {
            self.model = default;
        }
        self.models.clear();
        self.models_cache.remove(id);
        self.fetch_models();
    }

    /// Manage models: hide/show each model in the normal selector.
    fn model_manager_modal(&mut self, ctx: &egui::Context) {
        if !self.show_model_manager {
            return;
        }
        let width = 780.0_f32.min(ctx.screen_rect().width() - 48.0);
        let mut open_integrations = false;
        let mut collapse_toggle: Option<String> = None;
        let mut toggles: Vec<(String, String, bool)> = Vec::new();

        // Models grouped by the main provider first, then by model vendor.
        let mut grouped: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        for provider in self.core.provider_ids() {
            let mut models = self.provider_models(&provider);
            models.sort();
            models.dedup();
            for model in models {
                let vendor = model_vendor(&provider, &model);
                grouped
                    .entry(provider.clone())
                    .or_default()
                    .entry(vendor)
                    .or_default()
                    .push(model);
            }
        }
        type VendorModels = Vec<(String, Vec<String>)>;
        let mut groups: Vec<(String, VendorModels)> = grouped
            .into_iter()
            .map(|(provider, vendors)| {
                let mut vendors: VendorModels = vendors.into_iter().collect();
                vendors.sort_by_key(|(vendor, _)| vendor.clone());
                for (_, models) in &mut vendors {
                    models.sort();
                }
                (provider, vendors)
            })
            .collect();
        groups.sort_by_key(|(provider, _)| pretty_provider(provider));

        // Per-model metadata: fetched (exact / normalized) layered over family
        // estimates. Built before the modal so the list can show context,
        // modalities and capabilities.
        let meta_map: HashMap<String, ModelMeta> = {
            let config = self.core.config();
            let mut map = HashMap::new();
            for (provider, vendors) in &groups {
                for (_, models) in vendors {
                    for model in models {
                        let mut meta = estimated_model_meta(model);
                        let exact_key = format!("{provider}/{model}");
                        if let Some(exact) = config.model_meta.get(&exact_key) {
                            meta.merge(exact);
                        } else if let Some(normalized) = config
                            .model_meta
                            .get(&format!("model/{}", normalize_model(model)))
                        {
                            // Cross-provider data: modalities/capabilities only;
                            // the aggregator's context window may not apply here.
                            let mut normalized = normalized.clone();
                            normalized.context_tokens = None;
                            meta.merge(&normalized);
                        }
                        map.insert(exact_key, meta);
                    }
                }
            }
            map
        };

        let closed = modal(ctx, "model-manager", "Manage models", width, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Customize which models appear in the model selector.")
                        .color(theme::MUTED)
                        .size(11.5),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("+  Connect an integration").clicked() {
                        open_integrations = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                ui.add(
                    egui::TextEdit::singleline(&mut self.manage_query)
                        .frame(false)
                        .hint_text("Search")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.add_space(4.0);
            ui.separator();

            let q = self.manage_query.to_lowercase();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .min_scrolled_height(430.0)
                .max_height(600.0)
                .show(ui, |ui| {
                    for (provider, vendors) in &groups {
                        let provider_matches =
                            q.is_empty() || pretty_provider(provider).to_lowercase().contains(&q);
                        let visible: Vec<(&String, Vec<&String>)> = vendors
                            .iter()
                            .filter_map(|(vendor, models)| {
                                let models: Vec<&String> = models
                                    .iter()
                                    .filter(|model| {
                                        provider_matches
                                            || vendor.to_lowercase().contains(&q)
                                            || model.to_lowercase().contains(&q)
                                    })
                                    .collect();
                                (!models.is_empty()).then_some((vendor, models))
                            })
                            .collect();
                        if visible.is_empty() {
                            continue;
                        }
                        let total: usize = visible.iter().map(|(_, models)| models.len()).sum();
                        let key = format!("provider:{provider}");
                        let collapsed = self.manage_collapsed.contains(&key);
                        if model_group_header(ui, &pretty_provider(provider), total, collapsed) {
                            collapse_toggle = Some(key);
                        }
                        if collapsed {
                            continue;
                        }
                        for (vendor, models) in visible {
                            if vendor != &pretty_provider(provider) {
                                ui.horizontal(|ui| {
                                    ui.add_space(26.0);
                                    ui.label(
                                        egui::RichText::new(vendor)
                                            .strong()
                                            .size(10.0)
                                            .color(theme::MUTED),
                                    );
                                });
                            }
                            for model in models {
                                let hidden = self.core.config().model_hidden(provider, model);
                                let meta = meta_map.get(&format!("{provider}/{model}"));
                                let detail = meta
                                    .map(|meta| {
                                        let mut lines = Vec::new();
                                        if let Some(tokens) = meta.context_tokens {
                                            lines.push(format!(
                                                "context: {}",
                                                format_tokens(tokens)
                                            ));
                                        }
                                        if let Some(tokens) = meta.max_output_tokens {
                                            lines.push(format!(
                                                "max output: {}",
                                                format_tokens(tokens)
                                            ));
                                        }
                                        if !meta.input.is_empty() {
                                            lines.push(format!("input: {}", meta.input.join(", ")));
                                        }
                                        if !meta.output.is_empty() {
                                            lines.push(format!(
                                                "output: {}",
                                                meta.output.join(", ")
                                            ));
                                        }
                                        lines.push(format!(
                                            "tools: {}",
                                            if meta.tools { "yes" } else { "no" }
                                        ));
                                        lines.push(format!(
                                            "reasoning: {}",
                                            if meta.reasoning { "yes" } else { "no" }
                                        ));
                                        lines.join("\n")
                                    })
                                    .unwrap_or_default();
                                ui.horizontal(|ui| {
                                    ui.add_space(38.0);
                                    ui.vertical(|ui| {
                                        let name = ui.label(
                                            egui::RichText::new(short_model(model))
                                                .size(12.5)
                                                .color(theme::TEXT),
                                        );
                                        if !detail.is_empty() {
                                            name.on_hover_text(&detail);
                                        }
                                        if let Some(meta) = meta {
                                            let summary = meta_summary(meta);
                                            if !summary.is_empty() {
                                                ui.label(
                                                    egui::RichText::new(summary)
                                                        .size(9.5)
                                                        .color(theme::MUTED),
                                                );
                                            }
                                        }
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if toggle_switch(ui, !hidden) {
                                                toggles.push((
                                                    provider.clone(),
                                                    model.clone(),
                                                    // Clicking flips visibility → new hidden state.
                                                    !hidden,
                                                ));
                                            }
                                        },
                                    );
                                });
                            }
                            ui.add_space(4.0);
                        }
                        ui.add_space(6.0);
                    }
                });
        });

        if let Some(provider) = collapse_toggle {
            if !self.manage_collapsed.remove(&provider) {
                self.manage_collapsed.insert(provider);
            }
        }
        if !toggles.is_empty() {
            for (provider, model, now_hidden) in &toggles {
                self.core
                    .config_mut()
                    .set_model_hidden(provider, model, *now_hidden);
            }
            self.save_config();
        }
        if open_integrations {
            self.show_model_manager = false;
            self.show_integrations = true;
            self.integrations_query.clear();
            self.connect_provider = None;
        } else if closed {
            self.show_model_manager = false;
        }
    }

    /// The full-window Settings surface: a left nav column and a content pane.
    /// Settings is general-only — providers, models and API keys live in the
    /// model picker and the Integrations manager.
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let mut prefs = self.core.config().ui.clone();
        let snapshot = prefs.clone();
        let mut back = false;
        let area = ui.available_size();

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(220.0, area.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(10.0);
                    if home_action(ui, icons::Icon::ArrowLeft, "Back to app") {
                        back = true;
                    }
                    ui.add_space(10.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_query)
                            .hint_text("Search settings")
                            .desired_width(190.0),
                    );
                    ui.add_space(8.0);
                    if self.settings_query.trim().is_empty() {
                        for section in SettingsSection::ALL {
                            if settings_nav_item(
                                ui,
                                section.label(),
                                self.settings_section == section,
                            ) {
                                self.settings_section = section;
                            }
                        }
                    } else {
                        let results = settings_search(&self.settings_query);
                        if results.is_empty() {
                            ui.label(
                                egui::RichText::new("No matches")
                                    .color(theme::MUTED)
                                    .size(11.5),
                            );
                        }
                        let mut jump = None;
                        for (label, section) in results {
                            if settings_nav_item(ui, label, false) {
                                jump = Some(section);
                            }
                        }
                        if let Some(section) = jump {
                            self.settings_section = section;
                            self.settings_query.clear();
                        }
                    }
                },
            );
            ui.add_space(6.0);
            let content_width = (ui.available_width() - 8.0).clamp(320.0, 760.0);
            ui.allocate_ui_with_layout(
                egui::vec2(content_width, area.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add_space(10.0);
                            match self.settings_section {
                                SettingsSection::General => self.settings_general(ui, &mut prefs),
                                SettingsSection::Appearance => {
                                    self.settings_appearance(ui, &mut prefs)
                                }
                                SettingsSection::Controls => self.settings_controls(ui),
                                SettingsSection::Extensions => self.settings_extensions(ui),
                                SettingsSection::Languages => self.settings_languages(ui),
                                SettingsSection::Skills => self.settings_skills(ui),
                                SettingsSection::About => self.settings_about(ui),
                            }
                        });
                },
            );
        });

        if prefs != snapshot {
            self.mode = AgentMode::from_key(&prefs.default_mode);
            self.show_extras = prefs.show_side_panel;
            self.reduce_motion = prefs.reduce_motion;
            if prefs.github_consent != snapshot.github_consent {
                self.github_login = None;
                self.github_checked = false;
                self.github_check_rx = None;
            }
            // Re-apply the theme when accessibility preferences change.
            if prefs.high_contrast != snapshot.high_contrast
                || prefs.text_scale != snapshot.text_scale
            {
                theme::apply_prefs(ui.ctx(), prefs.high_contrast, prefs.text_scale);
            }
            self.core.config_mut().ui = prefs;
            self.save_config();
        }
        if back {
            self.show_settings = false;
        }
    }

    /// The recent-logs viewer (palette → "Show logs").
    fn logs_window(&mut self, ctx: &egui::Context) {
        if !self.logs_open {
            return;
        }
        let lines = crate::logbuf::buffer().snapshot();
        let mut export = false;
        let close = modal(ctx, "logs", "Logs", 820.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("{} line(s), oldest first", lines.len()))
                        .color(theme::MUTED)
                        .size(11.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, "Export logs")
                        .on_hover_text("Save these logs to a file you can share")
                        .clicked()
                    {
                        export = true;
                    }
                });
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &lines {
                        ui.label(
                            egui::RichText::new(line)
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT),
                        );
                    }
                });
        });
        if export {
            let dir = ide_core::config::Config::dir().join("logs");
            match crate::logbuf::export(&dir, &lines) {
                Ok(path) => self.report_success(format!(
                    "Exported logs to {}",
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string())
                )),
                Err(err) => self.report_error(format!("log export failed: {err}")),
            }
        }
        if close {
            self.logs_open = false;
        }
    }

    /// The context-budget viewer (palette → "Context budget"): what the agent
    /// last sent, split by source, against the effective input budget.
    fn context_window(&mut self, ctx: &egui::Context) {
        if !self.show_context {
            return;
        }
        let prefs_budget = self.core.config().ui.input_budget_tokens;
        let effective =
            self.core
                .config()
                .usable_input_tokens(&self.provider_id, &self.model, prefs_budget);
        let estimate = self.last_estimate;
        let close = modal(ctx, "context-budget", "Context budget", 560.0, |ui| {
            context_body(ui, estimate, effective);
        });
        if close {
            self.show_context = false;
        }
    }

    fn settings_general(&mut self, ui: &mut egui::Ui, prefs: &mut UiPrefs) {
        self.settings_heading(ui, "General", "Startup and default behavior");
        self.settings_toggle_row(
            ui,
            "Reopen the last project on launch",
            "Otherwise Rush starts on Home.",
            &mut prefs.reopen_last_project,
        );
        self.settings_toggle_row(
            ui,
            "Show the side panel on startup",
            "The tools panel beside the chat.",
            &mut prefs.show_side_panel,
        );
        self.settings_toggle_row(
            ui,
            "Use my GitHub login",
            "Lets Diff and Browser use the gh CLI and git credentials you are signed in with.",
            &mut prefs.github_consent,
        );
        self.settings_toggle_row(
            ui,
            "Agent memory",
            "Lets the agent keep project notes (committed) and app-wide preferences. Off removes the memory tools and skips the prompt block.",
            &mut prefs.memory,
        );
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Default autonomy mode")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Plan declines edits, Ask prompts, Auto applies.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match prefs.default_mode.as_str() {
                    "plan" => "Plan",
                    "auto" => "Auto",
                    _ => "Ask",
                };
                egui::ComboBox::from_id_salt("settings-mode")
                    .selected_text(label)
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut prefs.default_mode, "plan".to_string(), "Plan");
                        ui.selectable_value(&mut prefs.default_mode, "ask".to_string(), "Ask");
                        ui.selectable_value(&mut prefs.default_mode, "auto".to_string(), "Auto");
                    });
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Input budget")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(
                        "Auto uses the model's context window minus a reply reserve; pick a value to cap it.",
                    )
                    .color(theme::MUTED)
                    .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("settings-budget")
                    .selected_text(if prefs.input_budget_tokens == 0 {
                        "Auto (model context)".to_string()
                    } else {
                        format!("{}k tokens", prefs.input_budget_tokens / 1000)
                    })
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut prefs.input_budget_tokens,
                            0,
                            "Auto (model context)",
                        );
                        for k in [16u32, 32, 48, 64, 96, 128] {
                            ui.selectable_value(
                                &mut prefs.input_budget_tokens,
                                k * 1000,
                                format!("{k}k tokens"),
                            );
                        }
                    });
            });
        });
        let context = self
            .core
            .config()
            .context_tokens(&self.provider_id, &self.model);
        let effective = self.core.config().usable_input_tokens(
            &self.provider_id,
            &self.model,
            prefs.input_budget_tokens,
        );
        ui.label(
            egui::RichText::new(format!(
                "{} context window · {}k effective input budget",
                format_tokens(context),
                effective / 1000
            ))
            .color(theme::MUTED)
            .size(11.0),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Fold old context")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(
                        "Older turns move to a searchable archive (the full chat is kept) so the \
                         model keeps almost its whole window for the live task.",
                    )
                    .color(theme::MUTED)
                    .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut prefs.fold_context, "");
            });
        });
        if prefs.fold_context {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Fold at")
                        .color(theme::MUTED)
                        .size(11.0),
                );
                egui::ComboBox::from_id_salt("settings-fold-trigger")
                    .selected_text(format!("{}% of budget", prefs.fold_trigger_pct))
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for pct in [80u32, 85, 90, 92, 95] {
                            ui.selectable_value(
                                &mut prefs.fold_trigger_pct,
                                pct,
                                format!("{pct}% of budget"),
                            );
                        }
                    });
                ui.label(
                    egui::RichText::new("keep last")
                        .color(theme::MUTED)
                        .size(11.0),
                );
                egui::ComboBox::from_id_salt("settings-fold-keep")
                    .selected_text(format!("{} turns", prefs.keep_recent_groups))
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for groups in [3u32, 5, 8, 12] {
                            ui.selectable_value(
                                &mut prefs.keep_recent_groups,
                                groups,
                                format!("{groups} turns"),
                            );
                        }
                    });
                ui.label(egui::RichText::new("target").color(theme::MUTED).size(11.0));
                egui::ComboBox::from_id_salt("settings-fold-target")
                    .selected_text(format!("{}%", prefs.fold_target_pct))
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for pct in [10u32, 20, 30, 40] {
                            ui.selectable_value(&mut prefs.fold_target_pct, pct, format!("{pct}%"));
                        }
                    });
            });
        }
        ui.add_space(12.0);
        if ui.button("Run agent setup again").clicked() {
            self.show_agent_setup = true;
            self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
            self.show_settings = false;
        }
        ui.add_space(8.0);
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui, prefs: &mut UiPrefs) {
        self.settings_heading(ui, "Appearance", "Theme, text size and motion");
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Theme")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Warm dark, one terracotta accent.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new("Warm dark")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            });
        });
        ui.add_space(8.0);
        self.settings_toggle_row(
            ui,
            "High contrast",
            "Pure-black surfaces, brighter borders and text, thicker focus strokes.",
            &mut prefs.high_contrast,
        );
        ui.add_space(4.0);
        // Text / UI scale.
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Text size")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Scales the whole interface.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::Slider::new(&mut prefs.text_scale, 0.8..=1.6)
                        .fixed_decimals(2)
                        .suffix("×"),
                );
            });
        });
        ui.add_space(8.0);
        self.settings_toggle_row(
            ui,
            "Reduce motion",
            "Disable the side-panel slide animation.",
            &mut prefs.reduce_motion,
        );
    }

    fn settings_controls(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Controls", "Keyboard shortcuts");

        // Rebindable actions (persisted in `UiPrefs::keybindings`).
        let editable = [
            ("save", "Save the active file"),
            ("close", "Close the active file"),
            ("palette", "Command palette"),
            ("find", "Find in the file"),
            ("send", "Send the message"),
            ("terminal", "Toggle the terminal"),
        ];
        ui.label(
            egui::RichText::new("Rebind (e.g. ctrl+shift+s)")
                .color(theme::MUTED)
                .size(11.0),
        );
        ui.add_space(4.0);
        let mut changed = false;
        egui::Grid::new("settings-keybindings")
            .num_columns(2)
            .spacing([28.0, 7.0])
            .show(ui, |ui| {
                for (action, label) in editable {
                    let mut spec = self.binding(action);
                    if ui
                        .add_sized(
                            egui::vec2(170.0, 24.0),
                            egui::TextEdit::singleline(&mut spec).font(egui::TextStyle::Monospace),
                        )
                        .changed()
                    {
                        self.core
                            .config_mut()
                            .ui
                            .keybindings
                            .insert(action.to_string(), spec.trim().to_string());
                        changed = true;
                    }
                    ui.label(egui::RichText::new(label).color(theme::MUTED).size(12.0));
                    ui.end_row();
                }
            });
        if changed {
            self.save_config();
        }

        // Report shortcut conflicts (same key bound to two actions). Editable
        // actions only — the fixed list below is unique by construction.
        let effective: Vec<(String, String)> = editable
            .iter()
            .map(|(action, _)| ((*action).to_string(), self.binding(action)))
            .collect();
        let pairs: Vec<(&str, &str)> = effective
            .iter()
            .map(|(action, spec)| (action.as_str(), spec.as_str()))
            .collect();
        for conflict in keybinding_conflicts(&pairs) {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!("⚠ {conflict}"))
                    .color(theme::WARN)
                    .size(11.0),
            );
        }

        ui.add_space(10.0);
        ui.label(
            egui::RichText::new("Fixed shortcuts")
                .color(theme::MUTED)
                .size(11.0),
        );
        ui.add_space(2.0);

        let rows = [
            ("Ctrl+P", "Command palette"),
            ("Ctrl+S", "Save the active file"),
            ("Ctrl+W", "Close the active file"),
            ("Ctrl+`", "Toggle the terminal"),
            ("Ctrl+Alt+R", "Open the diff tab"),
            ("Ctrl+Alt+B", "Toggle the browser tab"),
            ("Ctrl+Alt+T", "Toggle the terminal tab"),
            ("Ctrl+Alt+E", "Toggle the explorer tab"),
            ("Ctrl+Alt+M", "Open the memory tab"),
            ("Ctrl+Alt+H", "Hover at the cursor"),
            ("F12", "Go to definition"),
            ("Ctrl+F12", "Go to type definition"),
            ("Ctrl+Shift+F12", "Go to implementation"),
            ("Shift+F12", "Find references"),
            ("Ctrl+T", "Workspace symbols"),
            ("Ctrl+.", "Code actions / quick fix"),
            ("Ctrl+Space", "Completion"),
            ("Ctrl+Shift+Space", "Signature help"),
            ("F2", "Rename symbol"),
            ("Shift+Alt+F", "Format document"),
            ("Ctrl+Alt+Down", "Add cursor below"),
            ("Ctrl+Alt+Up", "Add cursor above"),
            ("Ctrl+Enter", "Send the message"),
            ("Shift+Tab", "Cycle Plan / Ask / Auto"),
            ("Esc", "Stop the running turn / dismiss"),
        ];
        egui::Grid::new("settings-shortcuts")
            .num_columns(2)
            .spacing([28.0, 7.0])
            .show(ui, |ui| {
                for (key, action) in rows {
                    ui.label(
                        egui::RichText::new(key)
                            .monospace()
                            .size(12.0)
                            .color(theme::TEXT),
                    );
                    ui.label(egui::RichText::new(action).color(theme::MUTED).size(12.0));
                    ui.end_row();
                }
            });
    }

    fn settings_extensions(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Extensions", "MCP servers the agent can call");
        let servers = self.core.mcp_servers().to_vec();
        let mut remove_mcp = None;
        if servers.is_empty() {
            ui.label(
                egui::RichText::new("No servers configured yet.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        }
        for (index, server) in servers.iter().enumerate() {
            let label = match server.transport {
                McpTransportKind::Http => {
                    format!(
                        "{} (http) {}",
                        server.name,
                        server.url.as_deref().unwrap_or("")
                    )
                }
                McpTransportKind::Stdio => format!(
                    "{} (stdio) {}",
                    server.name,
                    server.command.as_deref().unwrap_or("")
                ),
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).size(12.0));
                if ui.small_button("×").clicked() {
                    remove_mcp = Some(index);
                }
            });
        }
        if let Some(index) = remove_mcp {
            self.core.remove_mcp_server(index);
            self.reconnect_mcp();
        }
        ui.add_space(12.0);
        ui.label(egui::RichText::new("Add a server").strong().size(13.0));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_mcp_name)
                    .hint_text("name")
                    .desired_width(110.0),
            );
            ui.checkbox(&mut self.new_mcp_http, "http");
        });
        ui.horizontal(|ui| {
            if self.new_mcp_http {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_url)
                        .hint_text("https://host/mcp")
                        .desired_width(300.0),
                );
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_command)
                        .hint_text("command")
                        .desired_width(140.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_args)
                        .hint_text("args")
                        .desired_width(200.0),
                );
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Add server").clicked() {
                self.add_mcp_server_from_fields();
                self.reconnect_mcp();
            }
            if ui.button("Reconnect").clicked() {
                self.reconnect_mcp();
            }
            ui.label(
                egui::RichText::new(format!("{} tools available", self.core.tool_count()))
                    .color(theme::MUTED)
                    .size(11.5),
            );
        });
    }

    fn settings_languages(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(
            ui,
            "Languages",
            "Language servers for diagnostics and navigation",
        );

        let mut servers = self.core.config().lsp_servers.clone();
        let mut remove: Option<usize> = None;
        let mut add = false;
        let mut changed = false;

        if servers.is_empty() {
            ui.label(
                egui::RichText::new("No language servers configured.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            ui.add_space(6.0);
        }

        for (index, server) in servers.iter_mut().enumerate() {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if toggle_switch(ui, server.enabled) {
                            server.enabled = !server.enabled;
                            changed = true;
                        }
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut server.language)
                                    .hint_text("language id")
                                    .desired_width(120.0),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut server.command)
                                    .hint_text("command")
                                    .desired_width(240.0),
                            )
                            .changed();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 18.0, theme::MUTED)
                                .on_hover_text("Remove")
                                .clicked()
                            {
                                remove = Some(index);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("args").color(theme::MUTED).size(10.5));
                        let mut args = server.args.join(" ");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut args)
                                    .hint_text("--stdio")
                                    .desired_width(320.0),
                            )
                            .changed()
                        {
                            server.args = args.split_whitespace().map(str::to_string).collect();
                            changed = true;
                        }
                    });
                });
            ui.add_space(6.0);
        }

        if theme::ghost_button(ui, "Add language server").clicked() {
            add = true;
        }
        let reload = theme::ghost_button(ui, "Reload servers").clicked();

        if let Some(index) = remove {
            servers.remove(index);
            changed = true;
        }
        if add {
            servers.push(LspServerConfig {
                language: String::new(),
                command: String::new(),
                args: Vec::new(),
                enabled: true,
            });
            changed = true;
        }
        if changed {
            self.core.config_mut().lsp_servers = servers;
            self.save_config();
        }
        if reload {
            self.lsp = None;
            self.ensure_lsp();
        }

        ui.add_space(10.0);
        if let Some(status) = &self.lsp_status {
            ui.label(egui::RichText::new(status).color(theme::MUTED).size(11.0));
        }
        ui.label(
            egui::RichText::new(
                "Servers are launched on demand and must be on PATH. Changes take effect on reload.",
            )
            .color(theme::MUTED)
            .size(10.5),
        );
    }

    fn settings_skills(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Skills", "Instruction packs the agent can follow");
        let skills: Vec<(String, String)> = self
            .core
            .skills()
            .skills()
            .iter()
            .map(|skill| (skill.name.clone(), skill.description.clone()))
            .collect();
        if skills.is_empty() {
            ui.label(
                egui::RichText::new("No skills discovered. Add a SKILL.md to a skills directory.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }
        for (name, description) in skills {
            ui.label(
                egui::RichText::new(name)
                    .strong()
                    .size(12.5)
                    .color(theme::TEXT),
            );
            if !description.trim().is_empty() {
                ui.label(
                    egui::RichText::new(description)
                        .color(theme::MUTED)
                        .size(11.0),
                );
            }
            ui.add_space(6.0);
        }
    }

    fn settings_about(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "About", "Rush IDE");
        ui.label(
            egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                .color(theme::TEXT)
                .size(12.5),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(
                "A fast, Windows-first coding IDE with its own rope editor core and a built-in \
                 coding agent. Bring your own provider API keys — there are no accounts.",
            )
            .color(theme::MUTED)
            .size(12.0),
        );

        ui.add_space(16.0);
        ui.label(
            egui::RichText::new("Updates")
                .strong()
                .color(theme::TEXT)
                .size(13.0),
        );
        ui.label(
            egui::RichText::new("GitHub repository to check for updates (owner/name).")
                .color(theme::MUTED)
                .size(11.5),
        );
        let mut repo = self.core.config().ui.update_repo.clone();
        let changed = ui
            .add(
                egui::TextEdit::singleline(&mut repo)
                    .hint_text("owner/name")
                    .desired_width(260.0),
            )
            .changed();
        if changed {
            self.core.config_mut().ui.update_repo = repo;
            self.save_config();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Check for updates").clicked() {
                self.check_for_updates();
            }
            if self.update_checking {
                ui.label(
                    egui::RichText::new("checking…")
                        .color(theme::MUTED)
                        .size(11.5),
                );
            } else if !self.status.is_empty() {
                ui.label(
                    egui::RichText::new(self.status.clone())
                        .color(theme::MUTED)
                        .size(11.5),
                );
            }
        });
    }

    fn settings_heading(&self, ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(18.0)
                .color(theme::TEXT),
        );
        ui.label(egui::RichText::new(subtitle).color(theme::MUTED).size(12.0));
        ui.add_space(16.0);
    }

    fn settings_toggle_row(
        &self,
        ui: &mut egui::Ui,
        title: &str,
        subtitle: &str,
        value: &mut bool,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(egui::RichText::new(subtitle).color(theme::MUTED).size(11.0));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if toggle_switch(ui, *value) {
                    *value = !*value;
                }
            });
        });
        ui.add_space(8.0);
    }
}

impl eframe::App for RushApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        // The composer re-sets this while it draws; if the composer isn't on
        // screen this frame, the mention popup must not linger at a stale spot.
        self.mention_input_rect = None;
        // Record the first-frame startup time (main sets `BOOT` at entry). Written
        // to `<config>/startup_ms.txt` so the harness can read it deterministically.
        if !self.startup_logged {
            self.startup_logged = true;
            if let Some(boot) = crate::BOOT.get() {
                let ms = boot.elapsed().as_millis();
                tracing::info!(startup_ms = ms as u64, "first frame");
                let path = ide_core::config::Config::dir().join("startup_ms.txt");
                let _ = std::fs::write(path, ms.to_string());
            }
        }
        self.poll_agent();
        self.poll_project_load();
        self.poll_git();
        self.poll_mcp();
        self.poll_approval();
        self.poll_probe();
        self.poll_models();
        self.poll_model_metadata();
        self.poll_update();
        self.poll_folder_picker();
        self.poll_github_login();
        self.ensure_github_login();
        self.poll_lsp();
        // Keep polling while model lists load (the manager updates live).
        if !self.models_fetching.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        // Debounced document sync so we don't flood the language server.
        if let Some(since) = self.lsp_dirty_at {
            if since.elapsed() > std::time::Duration::from_millis(350) {
                self.lsp_dirty_at = None;
                self.lsp_change_active();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
        }

        if self.show_icons {
            self.icons_gallery(ctx);
            return;
        }

        // Guard against losing unsaved edits when the window is closed (the
        // custom title bar, the palette's Quit, or the OS).
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_quit && self.any_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_quit = true;
            } else if !self.allow_quit {
                // No unsaved work: record the scroll position before we exit.
                self.flush_scroll();
            }
        }

        // Mirror dirty buffers to the crash-safe backup dir.
        self.autosave_backups();

        // Drag-and-drop: open dropped files, or switch to a dropped folder.
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        for path in dropped {
            if path.is_dir() {
                self.project_path = path.display().to_string();
                self.open_project();
            } else {
                self.open_file(path);
            }
        }

        let save_binding = self.binding("save");
        if key_spec_matches(ctx, &save_binding) {
            self.save_file();
        }
        let close_binding = self.binding("close");
        if key_spec_matches(ctx, &close_binding) {
            if let Some(index) = self.active_file {
                self.close_file(index);
            }
        }
        // In-file find/replace.
        let find_binding = self.binding("find");
        if key_spec_matches(ctx, &find_binding) {
            self.find_open = true;
            self.find_request_focus = true;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::H)) {
            self.find_open = true;
            self.find_replace_open = true;
            self.find_request_focus = true;
        }
        if self.find_open {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.find_open = false;
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F3)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.find_prev();
                } else {
                    self.find_next();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.find_prev();
                } else {
                    self.find_next();
                }
            }
            self.recompute_find();
        }
        let send_binding = self.binding("send");
        if key_spec_matches(ctx, &send_binding) {
            self.send();
        }
        let palette_binding = self.binding("palette");
        if key_spec_matches(ctx, &palette_binding) {
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
            self.palette_index = 0;
        }
        // Language-server actions.
        if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
            if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift) {
                self.request_implementation();
            } else if ctx.input(|i| i.modifiers.ctrl) {
                self.request_type_definition();
            } else if ctx.input(|i| i.modifiers.shift) {
                self.request_references();
            } else {
                self.request_definition();
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::T)) {
            self.workspace_symbols_open = !self.workspace_symbols_open;
            if self.workspace_symbols_open {
                self.workspace_query.clear();
                self.request_workspace_symbols();
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Period)) {
            self.request_code_actions();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Space)) {
            self.request_signature();
        }
        if ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Space))
        {
            self.request_completion();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::H)) {
            self.request_hover();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F2)) && self.active_file.is_some() {
            self.rename_open = true;
            self.rename_input.clear();
        }
        if ctx.input(|i| i.modifiers.shift && i.modifiers.alt && i.key_pressed(egui::Key::F)) {
            self.request_format();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.hover_text = None;
            self.signature_help.clear();
            self.completion_items.clear();
            self.completion_request = None;
        }
        // Quick actions that mirror the welcome buttons and the tools panel.
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::R)) {
            self.open_tool_tab(SidebarTab::Review);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::B)) {
            self.open_tool_tab(SidebarTab::Browser);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::T)) {
            self.toggle_terminal();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::E)) {
            self.focus_explorer();
            self.show_home = false;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::M)) {
            self.open_tool_tab(SidebarTab::Memory);
            self.show_home = false;
        }
        // Shift+Tab cycles autonomy mode (as in Claude Code / Cursor).
        if ctx.input(|i| i.key_pressed(egui::Key::Tab) && i.modifiers.shift) {
            self.mode = self.mode.next();
        }
        // Esc interrupts a running turn.
        if self.busy && !self.palette_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_agent();
        }
        // Toggle the integrated terminal (default Ctrl+`).
        let terminal_binding = self.binding("terminal");
        if key_spec_matches(ctx, &terminal_binding) {
            self.toggle_terminal();
        }

        self.top_bar(ctx);
        // With a file open the editor owns the centre; the agent chat rides in
        // a panel on the left (the tools panel stays on the right).
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && self.active_file.is_some()
            && self.show_chat_panel
        {
            self.chat_side_panel(ctx);
        }
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && self.active_file.is_some()
            && !self.show_chat_panel
        {
            self.chat_collapsed_rail(ctx);
        }
        if !self.show_home && !self.show_settings && !self.show_agent_setup {
            self.extra_panel(ctx);
        }
        self.main_panel(ctx);
        self.panel_toggle(ctx);
        self.integrations_modal(ctx);
        self.model_manager_modal(ctx);
        self.new_project_modal(ctx);
        self.rename_modal(ctx);
        self.close_confirm_window(ctx);
        self.quit_confirm_window(ctx);
        self.restore_window(ctx);
        self.approval_window(ctx);
        self.git_window(ctx);
        self.review_window(ctx);
        self.help_window(ctx);
        // First run: offer the three agent capabilities once (skippable).
        if !self.show_home
            && !self.show_settings
            && !self.show_agent_setup
            && !self.core.config().ui.agent_setup_seen
            && !self.busy
            && !demo_harness()
        {
            self.show_agent_setup = true;
            self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
        }
        self.logs_window(ctx);
        self.context_window(ctx);
        self.palette(ctx);
        self.model_menu(ctx);
        self.effort_menu(ctx);
        self.mention_menu(ctx);
        self.completion_popup(ctx);
        self.references_window(ctx);
        self.workspace_symbols_window(ctx);
        self.code_actions_window(ctx);
        self.find_bar(ctx);
        self.image_preview(ctx);
        self.toast_pill(ctx);

        // One foreground pass gives every focused control (including custom-
        // painted ones) a visible focus ring for keyboard navigation.
        let skip: Vec<egui::Id> = [self.composer_input_id, self.terminal_input_id]
            .into_iter()
            .flatten()
            .collect();
        paint_focus_ring(ctx, &skip);

        // Poll the shell while the terminal tab is visible; egui otherwise
        // sleeps between input events and would never drain the PTY.
        if self.show_extras
            && !self.show_home
            && self.active_tool_tab() == Some(SidebarTab::Terminal)
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        record_frame(self, frame_start, ctx);
    }
}

/// Record this frame's UI build time and, while the typing/scroll harness is
/// active, drive continuous repaints and write the latency summary when done.
fn record_frame(app: &mut RushApp, start: Instant, ctx: &egui::Context) {
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    if app.frame_ms.len() >= 1200 {
        app.frame_ms.remove(0);
    }
    app.frame_ms.push(ms);
    if app.typing_frames_left > 0 {
        match app.typing_mode {
            1 => {
                // Simulate typing at a fixed spot: insert then remove a char on
                // alternating frames, so the line stays short (measuring relayout
                // cost, not an ever-growing line) while the revision bumps each
                // frame and the view stays on that line.
                if let Some(index) = app.active_file {
                    let pos = match app.typing_pos {
                        Some(pos) => pos,
                        None => {
                            let buffer = &app.files[index].buffer;
                            let pos = buffer.line_to_char(5000).min(buffer.len_chars());
                            app.typing_pos = Some(pos);
                            pos
                        }
                    };
                    let buffer = &mut app.files[index].buffer;
                    let caret = if app.typing_toggle {
                        if pos < buffer.len_chars() {
                            buffer.remove(pos, pos + 1);
                        }
                        pos
                    } else {
                        buffer.insert(pos, "x");
                        pos + 1
                    };
                    app.typing_toggle = !app.typing_toggle;
                    if let Some(key) = app.active_scroll_key.clone() {
                        if let Some(state) = app.editor_states.get_mut(&key) {
                            state.reset(caret);
                        }
                    }
                }
            }
            2 => {
                if let Some(key) = app.active_scroll_key.clone() {
                    if let Some(state) = app.editor_states.get_mut(&key) {
                        state.set_scroll_y(app.active_scroll_y + 40.0);
                    }
                }
            }
            _ => {}
        }
        app.typing_frames_left -= 1;
        ctx.request_repaint();
        if app.typing_frames_left == 0 {
            write_frame_stats(app);
        }
    }
}

/// Write the p50/p95/max frame times (ms) to `<config>/frame_ms.txt`.
fn write_frame_stats(app: &RushApp) {
    let mut sorted = app.frame_ms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |q: f32| -> f32 {
        if sorted.is_empty() {
            return 0.0;
        }
        let idx = ((sorted.len() as f32 - 1.0) * q).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    };
    let out = format!(
        "frames={}\np50={:.2}\np95={:.2}\nmax={:.2}\n",
        sorted.len(),
        pick(0.50),
        pick(0.95),
        sorted.last().copied().unwrap_or(0.0),
    );
    tracing::info!(summary = %out.replace('\n', " "), "frame latency");
    let path = ide_core::config::Config::dir().join("frame_ms.txt");
    let _ = std::fs::write(path, out);
}

/// Ask the desktop window manager to round the window's corners (Windows 11).
/// A maximized window keeps square corners automatically, so this only shows
/// while the window is floating.
fn round_window_corners(cc: &eframe::CreationContext<'_>) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
        if let Ok(handle) = cc.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                dwm_round_corners(win32.hwnd.get());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = cc;
}

#[cfg(windows)]
fn dwm_round_corners(hwnd: isize) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const core::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    // DWMWA_WINDOW_CORNER_PREFERENCE / DWMWCP_ROUND (Windows 11 22000+).
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    let preference: u32 = DWMWCP_ROUND;
    // Best-effort: older Windows just returns an error we ignore.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
    }
}

/// A classic window control (minimize / maximize / close) with a hover fill.
fn window_button(ui: &mut egui::Ui, icon: icons::Icon, is_close: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 36.0), egui::Sense::click());
    if response.hovered() {
        let bg = if is_close {
            theme::DANGER
        } else {
            theme::PANEL_ALT
        };
        ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, bg);
    }
    let color = if response.hovered() && is_close {
        egui::Color32::WHITE
    } else if response.hovered() {
        theme::TEXT
    } else {
        theme::MUTED
    };
    icons::paint(ui.painter(), rect.center(), icons::GLYPH, color, icon);
    response
}

// ---------------------------------------------------------------------------
// Integrations catalog & small manager widgets
// ---------------------------------------------------------------------------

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

const INTEGRATIONS: &[Integration] = &[
    Integration {
        id: "anthropic",
        name: "Anthropic",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com",
        default_model: "claude-sonnet-4-5",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "openai",
        name: "OpenAI",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "openrouter",
        name: "OpenRouter",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://openrouter.ai/api/v1",
        default_model: "anthropic/claude-sonnet-4.5",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "google",
        name: "Google Gemini",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "gemini-2.5-flash",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "github-copilot",
        name: "GitHub Copilot",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.githubcopilot.com",
        default_model: "gpt-4o",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "ollama",
        name: "Ollama (local)",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "http://localhost:11434/v1",
        default_model: "qwen2.5-coder:14b",
        section: IntegrationSection::Popular,
    },
    Integration {
        id: "nvidia",
        name: "Nvidia",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://integrate.api.nvidia.com/v1",
        default_model: "meta/llama-3.1-70b-instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "baseten",
        name: "Baseten",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://bridge.baseten.co/v1/direct",
        default_model: "meta-llama/Llama-3.1-70B-Instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "together",
        name: "Together",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.together.xyz/v1",
        default_model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "groq",
        name: "Groq",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.groq.com/openai/v1",
        default_model: "llama-3.3-70b-versatile",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "deepseek",
        name: "DeepSeek",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "fireworks",
        name: "Fireworks",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.fireworks.ai/inference/v1",
        default_model: "accounts/fireworks/models/llama-v3p1-70b-instruct",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "xai",
        name: "xAI",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.x.ai/v1",
        default_model: "grok-2-latest",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "mistral",
        name: "Mistral",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.mistral.ai/v1",
        default_model: "mistral-large-latest",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "cerebras",
        name: "Cerebras",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.cerebras.ai/v1",
        default_model: "llama3.1-70b",
        section: IntegrationSection::Service,
    },
    Integration {
        id: "perplexity",
        name: "Perplexity",
        kind: ProviderKind::OpenAiCompatible,
        base_url: "https://api.perplexity.ai",
        default_model: "sonar",
        section: IntegrationSection::Service,
    },
];

fn find_integration(id: &str) -> Option<&'static Integration> {
    INTEGRATIONS.iter().find(|i| i.id == id)
}

fn integration_name(id: &str) -> String {
    find_integration(id)
        .map(|i| i.name.to_string())
        .unwrap_or_else(|| pretty_provider(id))
}

/// A provider row in the Integrations list: icon, name, and a key-source badge.
fn integration_row(ui: &mut egui::Ui, name: &str, badge: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, egui::CornerRadius::same(8), theme::PANEL_ALT);
    }
    icons::paint(
        painter,
        egui::pos2(rect.left() + 16.0, rect.center().y),
        14.0,
        theme::MUTED,
        icons::Icon::Dot,
    );
    let name_galley = painter.layout_no_wrap(
        name.to_string(),
        egui::FontId::proportional(13.0),
        theme::TEXT,
    );
    let name_size = name_galley.size();
    let name_x = rect.left() + 34.0;
    painter.galley(
        egui::pos2(name_x, rect.center().y - name_size.y / 2.0),
        name_galley,
        theme::TEXT,
    );
    if !badge.is_empty() {
        let badge_x = name_x + name_size.x + 10.0;
        let badge_galley = painter.layout_no_wrap(
            badge.to_string(),
            egui::FontId::proportional(9.5),
            theme::MUTED,
        );
        let badge_size = badge_galley.size();
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(badge_x, rect.center().y - 9.0),
            egui::vec2(badge_size.x + 12.0, 18.0),
        );
        painter.rect_filled(badge_rect, egui::CornerRadius::same(5), theme::PANEL_ALT);
        painter.galley(
            egui::pos2(badge_x + 6.0, rect.center().y - badge_size.y / 2.0),
            badge_galley,
            theme::MUTED,
        );
    }
    response.clicked()
}

/// A collapsible provider header in Manage models.
fn model_group_header(ui: &mut egui::Ui, name: &str, count: usize, collapsed: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, egui::CornerRadius::same(7), theme::PANEL_ALT);
    }
    let icon = if collapsed {
        icons::Icon::ChevronRight
    } else {
        icons::Icon::ChevronDown
    };
    icons::paint(
        painter,
        egui::pos2(rect.left() + 12.0, rect.center().y),
        12.0,
        theme::MUTED,
        icon,
    );
    painter.text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(12.5),
        theme::TEXT,
    );
    painter.text(
        egui::pos2(rect.right() - 12.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        count.to_string(),
        egui::FontId::proportional(10.5),
        theme::MUTED,
    );
    response.clicked()
}

/// A small iOS-style on/off switch. Returns `true` when clicked.
fn toggle_switch(ui: &mut egui::Ui, on: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 18.0), egui::Sense::click());
    let t = ui
        .ctx()
        .animate_bool_with_time(response.id.with("on"), on, 0.16);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let painter = ui.painter();
    let track = lerp_color(theme::BORDER, theme::ACCENT, t);
    painter.rect_filled(rect, egui::CornerRadius::same(9), track);
    if hover > 0.0 {
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(9),
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.4 * hover)),
            egui::StrokeKind::Inside,
        );
    }
    let knob_x = egui::lerp((rect.left() + 9.0)..=(rect.right() - 9.0), t);
    painter.circle_filled(
        egui::pos2(knob_x, rect.center().y),
        6.5,
        egui::Color32::from_rgb(244, 242, 238),
    );
    response.clicked()
}

/// What the wizard's right panel asked for after a frame.
#[derive(Default)]
struct SetupNav {
    back: bool,
    next: bool,
    done: bool,
    skip: bool,
}

/// Small uppercase label used above titles and preview groups.
fn setup_eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .strong()
            .size(10.5)
            .color(theme::MUTED),
    );
}

/// The left-hand panel: one concrete preview per wizard step.
fn setup_preview_panel(
    ui: &mut egui::Ui,
    step: usize,
    width: f32,
    height: f32,
    art: Option<&egui::TextureHandle>,
) {
    egui::Frame::NONE
        .fill(theme::PANEL)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.set_height(height);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("agent-setup-preview")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                setup_eyebrow(ui, "PREVIEW");
                                ui.add_space(8.0);
                                let title = match step {
                                    0 => "Find the function, not the file",
                                    1 => "Long chats stay workable",
                                    _ => "Only the tools in play",
                                };
                                ui.label(
                                    egui::RichText::new(title)
                                        .font(theme::serif(22.0))
                                        .color(theme::TEXT),
                                );
                                ui.add_space(18.0);
                                if let Some(texture) = art {
                                    let width = ui.available_width();
                                    let ratio = texture.size()[1] as f32 / texture.size()[0] as f32;
                                    let response = ui.add(
                                        egui::Image::new(texture)
                                            .fit_to_exact_size(egui::vec2(width, width * ratio))
                                            .corner_radius(egui::CornerRadius::same(12)),
                                    );
                                    ui.painter().rect_stroke(
                                        response.rect,
                                        egui::CornerRadius::same(12),
                                        egui::Stroke::new(1.0_f32, theme::BORDER),
                                        egui::StrokeKind::Inside,
                                    );
                                } else {
                                    // Fallback when the embedded art cannot be decoded.
                                    setup_illustration(ui, step, ui.available_width());
                                }
                            });
                    },
                );
            });
        });
}

/// A hand-drawn vector illustration for one wizard step (no image assets).
fn setup_illustration(ui: &mut egui::Ui, step: usize, width: f32) {
    let height = (width * 0.58).clamp(220.0, 330.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(12),
        theme::BG,
        egui::Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(22.0);
    match step {
        0 => draw_code_map(painter, inner),
        1 => draw_tool_hub(painter, inner),
        _ => draw_memory(painter, inner),
    }
}

fn paint_card(
    painter: &egui::Painter,
    rect: egui::Rect,
    fill: egui::Color32,
    stroke: egui::Color32,
) {
    painter.rect(
        rect,
        egui::CornerRadius::same(7),
        fill,
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
}

fn paint_link(painter: &egui::Painter, from: egui::Pos2, to: egui::Pos2) {
    painter.line_segment(
        [from, to],
        egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.35)),
    );
}

/// Step 1: a map of code blocks with one symbol picked out under a magnifier.
fn draw_code_map(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);
    let node = |x: f32, y: f32, nw: f32, nh: f32| {
        egui::Rect::from_center_size(at(x, y), egui::vec2(w * nw, h * nh))
    };

    let faint = [
        (0.14, 0.24, 0.13, 0.16),
        (0.34, 0.14, 0.11, 0.12),
        (0.16, 0.66, 0.15, 0.16),
        (0.40, 0.76, 0.10, 0.12),
        (0.40, 0.42, 0.10, 0.12),
    ];
    let rects: Vec<egui::Rect> = faint
        .iter()
        .map(|(x, y, nw, nh)| node(*x, *y, *nw, *nh))
        .collect();
    for pair in [(0, 1), (0, 2), (0, 4), (2, 3), (4, 1), (4, 3)] {
        paint_link(painter, rects[pair.0].center(), rects[pair.1].center());
    }
    for rect in &rects {
        paint_card(painter, *rect, theme::PANEL_ALT, theme::BORDER);
        paint_bars(painter, *rect, theme::MUTED.gamma_multiply(0.35));
    }

    // The picked symbol: accent node + a detail card showing its body.
    let picked = node(0.52, 0.52, 0.13, 0.15);
    paint_link(painter, rects[4].center(), picked.center());
    paint_card(painter, picked, theme::PANEL_ALT, theme::ACCENT);
    paint_bars(painter, picked, theme::ACCENT);

    let detail = egui::Rect::from_min_size(at(0.63, 0.40), egui::vec2(w * 0.32, h * 0.44));
    paint_card(
        painter,
        detail,
        theme::PANEL_ALT,
        theme::MUTED.gamma_multiply(0.5),
    );
    let mut y = detail.top() + 14.0;
    for (index, frac) in [0.62_f32, 0.86, 0.44, 0.72].iter().enumerate() {
        let width = (detail.width() - 24.0) * frac;
        let color = if index == 1 {
            theme::ACCENT
        } else {
            theme::MUTED.gamma_multiply(0.35)
        };
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(detail.left() + 12.0, y), egui::vec2(width, 4.0)),
            egui::CornerRadius::same(2),
            color,
        );
        y += 13.0;
    }

    // Magnifier over the picked node.
    let center = picked.center();
    let radius = h * 0.17;
    painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, theme::ACCENT));
    painter.line_segment(
        [
            center + egui::vec2(radius * 0.7, radius * 0.7),
            center + egui::vec2(radius * 1.25, radius * 1.25),
        ],
        egui::Stroke::new(2.0_f32, theme::ACCENT),
    );
}

/// Step 2: a hub wired to modules, one guarded, some dimmed.
fn draw_tool_hub(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);

    let hub = egui::Rect::from_center_size(inner.center(), egui::vec2(w * 0.24, h * 0.30));
    let modules = [
        (-0.36, -0.28, false),
        (0.36, -0.30, false),
        (-0.40, 0.30, false),
        (0.38, 0.32, true),
        (0.02, -0.42, false),
    ];
    let chip = |x: f32, y: f32| {
        egui::Rect::from_center_size(at(0.5 + x, 0.5 + y), egui::vec2(w * 0.16, h * 0.18))
    };

    for (index, (x, y, accent)) in modules.iter().enumerate() {
        let rect = chip(*x, *y);
        paint_link(painter, hub.center(), rect.center());
        let fill = if *accent {
            theme::ACCENT_DIM
        } else {
            theme::PANEL_ALT
        };
        let stroke = if *accent {
            theme::ACCENT
        } else {
            theme::BORDER
        };
        paint_card(painter, rect, fill, stroke);
        paint_bars(
            painter,
            rect,
            if *accent {
                theme::ACCENT
            } else {
                theme::MUTED.gamma_multiply(0.35)
            },
        );
        if index == 1 {
            // Guarded connection: a shield on the link.
            let mid = (hub.center() + rect.center().to_vec2()) * 0.5;
            let s = egui::vec2(w * 0.030, h * 0.075);
            let points = vec![
                mid + egui::vec2(-s.x, -s.y),
                mid + egui::vec2(s.x, -s.y),
                mid + egui::vec2(s.x, s.y * 0.35),
                mid + egui::vec2(0.0, s.y),
                mid + egui::vec2(-s.x, s.y * 0.35),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                theme::ACCENT,
                egui::Stroke::new(1.0_f32, theme::BG),
            ));
        }
    }

    paint_card(painter, hub, theme::PANEL_ALT, theme::ACCENT);
    for (index, frac) in [0.52_f32, 0.68, 0.38].iter().enumerate() {
        let width = (hub.width() - 24.0) * frac;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(hub.left() + 12.0, hub.top() + 16.0 + index as f32 * 13.0),
                egui::vec2(width, 4.0),
            ),
            egui::CornerRadius::same(2),
            theme::MUTED.gamma_multiply(0.45),
        );
    }
}

/// Step 3: a stack of turns folding down into an archive, one card pulled back.
fn draw_memory(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);

    // Live turns stacked on the left (each card stays visible).
    for index in 0..3 {
        let rect = egui::Rect::from_min_size(
            at(0.05 + index as f32 * 0.035, 0.10 + index as f32 * 0.19),
            egui::vec2(w * 0.24, h * 0.20),
        );
        paint_card(painter, rect, theme::PANEL_ALT, theme::BORDER);
        paint_bars(painter, rect, theme::MUTED.gamma_multiply(0.35));
    }
    paint_link(painter, at(0.30, 0.30), at(0.42, 0.38));
    paint_link(painter, at(0.30, 0.62), at(0.42, 0.56));

    // Compressed bars in the middle.
    for index in 0..4 {
        let width = w * (0.17 - index as f32 * 0.014);
        painter.rect_filled(
            egui::Rect::from_min_size(
                at(0.42, 0.36 + index as f32 * 0.065),
                egui::vec2(width, 4.0),
            ),
            egui::CornerRadius::same(2),
            theme::MUTED.gamma_multiply(0.35),
        );
    }

    // Archive drawer on the right.
    let drawer = egui::Rect::from_min_size(at(0.60, 0.34), egui::vec2(w * 0.30, h * 0.46));
    paint_card(painter, drawer, theme::PANEL_ALT, theme::BORDER);
    for index in 0..2 {
        painter.line_segment(
            [
                egui::pos2(
                    drawer.left() + 12.0,
                    drawer.top() + 18.0 + index as f32 * 18.0,
                ),
                egui::pos2(
                    drawer.right() - 12.0,
                    drawer.top() + 18.0 + index as f32 * 18.0,
                ),
            ],
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.5)),
        );
    }

    // One turn pulled out above the drawer, with an upward retrieval arrow.
    let pulled = egui::Rect::from_min_size(at(0.61, 0.04), egui::vec2(w * 0.26, h * 0.20));
    paint_card(painter, pulled, theme::ACCENT_DIM, theme::ACCENT);
    paint_bars(painter, pulled, theme::ACCENT);

    let start = at(0.73, 0.33);
    let tip = at(0.73, 0.275);
    painter.line_segment([start, tip], egui::Stroke::new(1.5_f32, theme::ACCENT));
    painter.line_segment(
        [tip, tip + egui::vec2(-6.0, 7.0)],
        egui::Stroke::new(1.5_f32, theme::ACCENT),
    );
    painter.line_segment(
        [tip, tip + egui::vec2(6.0, 7.0)],
        egui::Stroke::new(1.5_f32, theme::ACCENT),
    );
}

/// Three short "text" bars inside a card, to suggest content without words.
fn paint_bars(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    for (index, frac) in [0.70_f32, 0.50, 0.62].iter().enumerate() {
        let width = (rect.width() - 20.0) * frac;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.top() + 10.0 + index as f32 * 8.0),
                egui::vec2(width, 3.0),
            ),
            egui::CornerRadius::same(2),
            color,
        );
    }
}

/// The right-hand panel: explanation, the confirmation control and navigation.
#[allow(clippy::too_many_arguments)]
fn setup_confirm_panel(
    ui: &mut egui::Ui,
    step: usize,
    width: f32,
    height: f32,
    prefs: &mut UiPrefs,
    tools: &[ide_app::AgentTool],
    permissions: &mut std::collections::BTreeMap<String, String>,
    tools_open: &mut bool,
) -> SetupNav {
    let mut nav = SetupNav::default();
    egui::Frame::NONE
        .fill(theme::PANEL)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.set_height(height);

                let scroll_h = (height - 48.0).max(140.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, scroll_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("agent-setup-confirm")
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                let (title, body) = match step {
                                    0 => (
                                        "Project code map",
                                        "The agent searches symbols across your project — Rust, \
                                         TypeScript/JavaScript, Python and Go — and reads only \
                                         the definition it picked. A 1,200-line file can cost one \
                                         function instead of the whole file, which keeps whole \
                                         files out of the context window.",
                                    ),
                                    1 => (
                                        "Conversation memory",
                                        "When a chat nears the input budget, older turns move to \
                                         a searchable archive instead of being dropped. Nothing \
                                         is deleted: the full transcript stays saved, readable and \
                                         searchable.",
                                    ),
                                    _ => (
                                        "Tools & MCP",
                                        "Rush always ships a small set of tools. MCP servers \
                                         publish their schemas only when the agent needs them, and \
                                         every side effect still asks for approval in Ask mode.",
                                    ),
                                };
                                ui.label(
                                    egui::RichText::new(title)
                                        .font(theme::serif(24.0))
                                        .color(theme::TEXT),
                                );
                                ui.add_space(10.0);
                                ui.label(egui::RichText::new(body).color(theme::TEXT).size(12.0));
                                ui.add_space(12.0);
                                let bullets = match step {
                                    0 => [
                                        "Search by name across the whole project",
                                        "Read one definition, not the whole file",
                                        "Refreshed after every agent edit",
                                    ],
                                    1 => [
                                        "Folds at 92% of the input budget",
                                        "Keeps the last 5 turns verbatim",
                                        "Search the archive at any time",
                                    ],
                                    _ => [
                                        "Built-ins are always available",
                                        "MCP schemas load only when needed",
                                        "Writes and MCP calls ask first",
                                    ],
                                };
                                for bullet in bullets {
                                    setup_bullet(ui, bullet);
                                }
                                ui.add_space(16.0);

                                match step {
                                    0 => setup_step(
                                        ui,
                                        "01",
                                        "Enable the code map",
                                        "search_symbols + read_symbol, refreshed on every edit.",
                                        &mut prefs.symbol_index,
                                    ),
                                    1 => setup_step(
                                        ui,
                                        "02",
                                        "Fold old context",
                                        &format!(
                                            "Trigger at {}%, keep the last {} turns verbatim.",
                                            prefs.fold_trigger_pct, prefs.keep_recent_groups
                                        ),
                                        &mut prefs.fold_context,
                                    ),
                                    _ => setup_tools_panel(ui, tools, tools_open, permissions),
                                }
                            });
                    },
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if step > 0 && theme::ghost_button(ui, "Back").clicked() {
                        nav.back = true;
                    }
                    if theme::ghost_button(ui, "Skip").clicked() {
                        nav.skip = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if step == 2 { "Done" } else { "Next" };
                        if theme::primary_button(ui, label).clicked() {
                            if step == 2 {
                                nav.done = true;
                            } else {
                                nav.next = true;
                            }
                        }
                    });
                });
            });
        });
    nav
}

/// Three small elongated dots, centered under the panels. The active dot grows
/// with a short animation; all are clickable.
fn setup_pager(ui: &mut egui::Ui, step: usize) -> Option<usize> {
    let count = 3usize;
    let gap = 7.0;
    let widths: Vec<f32> = (0..count)
        .map(|index| {
            let t = ui.ctx().animate_bool_with_time(
                ui.id().with(("setup-dot", index)),
                index == step,
                0.18,
            );
            egui::lerp(16.0..=26.0, t)
        })
        .collect();
    let total = widths.iter().sum::<f32>() + gap * (count as f32 - 1.0);
    let start = ((ui.available_width() - total) * 0.5).max(0.0);

    let mut clicked = None;
    ui.scope(|ui| {
        // Explicit gaps only; default item spacing would shift the row right.
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            ui.add_space(start);
            for (index, width) in widths.iter().enumerate() {
                if index > 0 {
                    ui.add_space(gap);
                }
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(*width, 5.0), egui::Sense::click());
                let hover = ui.ctx().animate_bool_with_time(
                    response.id.with("hover"),
                    response.hovered(),
                    0.12,
                );
                let color = if index == step {
                    theme::ACCENT
                } else {
                    lerp_color(theme::BORDER, theme::MUTED, hover)
                };
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::same(3), color);
                if response.clicked() {
                    clicked = Some(index);
                }
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        });
    });
    clicked
}

/// A muted bullet line used in the confirmation panel.
fn setup_bullet(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("•").color(theme::ACCENT).size(11.0));
        ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.5));
    });
}

/// A settings row: number badge, title + detail, and an animated switch on the
/// right. The whole row is clickable and gets a soft hover lift.
fn setup_step(ui: &mut egui::Ui, index: &str, title: &str, detail: &str, enabled: &mut bool) {
    let mut switch_clicked = false;
    let response = egui::Frame::NONE
        .fill(theme::PANEL_ALT)
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                setup_step_badge(ui, index);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 50.0).max(120.0));
                    ui.label(
                        egui::RichText::new(title)
                            .strong()
                            .size(14.0)
                            .color(theme::TEXT),
                    );
                    ui.add_space(3.0);
                    ui.label(egui::RichText::new(detail).color(theme::MUTED).size(11.5));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    switch_clicked = setup_switch(ui, enabled, title).clicked();
                });
            });
        })
        .response;

    let row = response.interact(egui::Sense::click());
    if row.clicked() && !switch_clicked {
        *enabled = !*enabled;
    }
    paint_row_hover(ui, &row);
}

/// The Tools & MCP configuration: one switch reveals the inline tool list, and
/// each tool gets a simple Allow / Ask / Deny dropdown.
fn setup_tools_panel(
    ui: &mut egui::Ui,
    tools: &[ide_app::AgentTool],
    open: &mut bool,
    permissions: &mut std::collections::BTreeMap<String, String>,
) {
    let mut switch_clicked = false;
    let mut row_clicked = false;
    let mut header_rect = None;
    let response = egui::Frame::NONE
        .fill(theme::PANEL_ALT)
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                let header = ui.horizontal_top(|ui| {
                    setup_step_badge(ui, "03");
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 50.0).max(120.0));
                        ui.label(
                            egui::RichText::new("Tool permissions")
                                .strong()
                                .size(14.0)
                                .color(theme::TEXT),
                        );
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "Show the tools this app offers and choose Allow, Ask or Deny \
                                 for each one.",
                            )
                            .color(theme::MUTED)
                            .size(11.5),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        switch_clicked =
                            setup_switch(ui, open, "Show tools and permissions").clicked();
                    });
                });
                header_rect = Some(header.response.rect);
                if *open {
                    ui.add_space(10.0);
                    for tool in tools {
                        row_clicked |= setup_tool_row(ui, tool, permissions);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("Add MCP servers in Settings → Extensions.")
                            .color(theme::MUTED)
                            .size(10.5),
                    );
                }
            });
        })
        .response;

    // Hover lifts the whole card like the other steps; clicking the header
    // toggles it. Hover-only so the card never steals clicks from the tool
    // dropdowns. Once expanded, the list owns the surface and the card is not
    // highlighted.
    if !*open {
        let card = response.interact(egui::Sense::hover());
        paint_row_hover(ui, &card);
    }
    if let Some(rect) = header_rect {
        // Leave the switch's right-hand area to the switch itself.
        let target = egui::Rect::from_min_max(
            rect.min,
            egui::pos2((rect.right() - 52.0).max(rect.left()), rect.bottom()),
        );
        let header = ui.interact(
            target,
            ui.id().with("agent-setup-tools-header"),
            egui::Sense::click(),
        );
        if header.clicked() && !switch_clicked && !row_clicked {
            *open = !*open;
        }
        if header.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
}

fn setup_tool_row(
    ui: &mut egui::Ui,
    tool: &ide_app::AgentTool,
    permissions: &mut std::collections::BTreeMap<String, String>,
) -> bool {
    let current = permissions
        .get(&tool.name)
        .cloned()
        .unwrap_or_else(|| tool.level.clone());
    let mut combo_clicked = false;
    let response = egui::Frame::NONE
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 100.0).max(140.0));
                    ui.label(
                        egui::RichText::new(&tool.name)
                            .monospace()
                            .size(11.5)
                            .color(theme::TEXT),
                    );
                    if !tool.description.is_empty() {
                        ui.label(
                            egui::RichText::new(&tool.description)
                                .color(theme::MUTED)
                                .size(10.5),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let inner = egui::ComboBox::from_id_salt(("tool-permission", &tool.name))
                        .selected_text(level_label(&current))
                        .width(84.0)
                        .show_ui(ui, |ui| {
                            for level in ["allow", "ask", "deny"] {
                                if ui
                                    .selectable_label(current == level, level_label(level))
                                    .clicked()
                                    && current != level
                                {
                                    permissions.insert(tool.name.clone(), level.to_string());
                                }
                            }
                        });
                    combo_clicked = inner.response.clicked();
                });
            });
        })
        .response;
    paint_row_hover(ui, &response);
    combo_clicked
}

fn level_label(level: &str) -> &'static str {
    match level {
        "allow" => "Allow",
        "deny" => "Deny",
        _ => "Ask",
    }
}

/// Soft hover lift shared by the wizard's cards and rows.
fn paint_row_hover(ui: &egui::Ui, response: &egui::Response) {
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    if hover > 0.0 {
        ui.painter().rect_filled(
            response.rect,
            egui::CornerRadius::same(10),
            egui::Color32::from_white_alpha((6.0 * hover) as u8),
        );
        ui.painter().rect_stroke(
            response.rect,
            egui::CornerRadius::same(10),
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.4 * hover)),
            egui::StrokeKind::Inside,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn setup_step_badge(ui: &mut egui::Ui, index: &str) {
    egui::Frame::NONE
        .fill(theme::ACCENT_DIM)
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(7, 4))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(index)
                    .monospace()
                    .size(10.5)
                    .color(theme::ACCENT),
            );
        });
}

/// A small iOS-style switch with an animated knob/track and a hover glow.
/// `Sense::click` keeps it Tab-focusable; Space toggles it.
fn setup_switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::click());
    if response.clicked() || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Space)))
    {
        *on = !*on;
    }
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, label));
    let t = ui
        .ctx()
        .animate_bool_with_time(ui.id().with(("setup-switch", label)), *on, 0.16);
    let hover = ui.ctx().animate_bool_with_time(
        ui.id().with(("setup-switch-hover", label)),
        response.hovered(),
        0.12,
    );
    let fill = lerp_color(theme::PANEL, theme::ACCENT, t);
    let mut border = lerp_color(theme::BORDER, theme::ACCENT, t);
    if hover > 0.0 {
        border = lerp_color(border, theme::MUTED, 0.45 * hover);
    }
    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(11),
        fill,
        egui::Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let knob_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    painter.circle_filled(
        egui::pos2(knob_x, rect.center().y),
        7.5,
        lerp_color(theme::MUTED, theme::BG, t),
    );
    response
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    egui::Color32::from_rgb(
        egui::lerp(a.r() as f32..=b.r() as f32, t) as u8,
        egui::lerp(a.g() as f32..=b.g() as f32, t) as u8,
        egui::lerp(a.b() as f32..=b.b() as f32, t) as u8,
    )
}

/// A centered, non-movable dialog: dimmed backdrop, title row, close button.
/// Returns `true` when the user asked to dismiss it (X, Esc, or a dialog button
/// wired to close). Clicking the backdrop does **not** dismiss it — that is how
/// a drag of the window starts while a dialog is open (the backdrop covers the
/// borderless title bar).
fn modal(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    modal_at(ctx, id, title, width, 0.0, add)
}

/// Like [`modal`] but anchored below the top edge by `drop` pixels (palettes).
fn modal_at(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    drop: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut close = false;
    // Modals are deliberately roomy: scale the requested width up a little,
    // capped to the screen.
    let width = (width * 1.12).min(ctx.screen_rect().width() - 32.0);
    let area = egui::Modal::default_area(egui::Id::new(id))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, drop));
    let response = egui::Modal::new(egui::Id::new(id))
        .area(area)
        .backdrop_color(theme::SCRIM)
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(title).strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(ui, icons::Icon::Close, 26.0, theme::MUTED)
                        .on_hover_text("Close")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);
            add(ui);
        });
    if response.is_top_modal {
        // The dialog is modal for the app, not for the OS window: the backdrop
        // covers the (borderless) title bar, so dragging it moves the window.
        if response.backdrop_response.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        // Opening a popup must not be undone by a stray click elsewhere; only
        // the dialog's own controls (or Esc) dismiss it.
        if !response.any_popup_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            close = true;
        }
    }
    close
}

/// One titled block of `(keys, action)` rows in the Help modal. Keys render as
/// small pills; the action label is muted, so the key column stands out.
fn help_section(ui: &mut egui::Ui, title: &str, rows: &[(&str, &str)]) {
    theme::section_label(ui, title);
    ui.add_space(4.0);
    egui::Grid::new(("help-section", title))
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (keys, action) in rows {
                theme::pill(ui, keys, theme::MUTED, theme::PANEL_ALT);
                ui.label(egui::RichText::new(*action).color(theme::MUTED).size(11.5));
                ui.end_row();
            }
        });
    ui.add_space(7.0);
}

/// Turn a keybinding spec (`ctrl+shift+s`) into a display label (`Ctrl+Shift+S`)
/// so the Help reference matches any user rebinds.
fn pretty_keys(spec: &str) -> String {
    let parts: Vec<String> = spec
        .split('+')
        .map(|part| {
            let lower = part.trim().to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => "Ctrl".to_string(),
                "shift" => "Shift".to_string(),
                "alt" => "Alt".to_string(),
                "cmd" | "meta" | "win" => "Cmd".to_string(),
                "enter" | "return" => "Enter".to_string(),
                "esc" | "escape" => "Esc".to_string(),
                "space" => "Space".to_string(),
                "tab" => "Tab".to_string(),
                "backspace" => "Backspace".to_string(),
                "delete" | "del" => "Del".to_string(),
                "up" => "↑".to_string(),
                "down" => "↓".to_string(),
                "left" => "←".to_string(),
                "right" => "→".to_string(),
                "" => String::new(),
                single if single.chars().count() == 1 => single.to_uppercase(),
                other => {
                    let mut chars = other.chars();
                    match chars.next() {
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                        None => String::new(),
                    }
                }
            }
        })
        .filter(|part| !part.is_empty())
        .collect();
    parts.join("+")
}

/// Rebuild the latest plan recorded in a conversation (used when resuming a
/// persisted session, whose `todo_write` calls are in the message history).
fn plan_from_history(messages: &[Message]) -> Vec<TodoItem> {
    let mut plan = Vec::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolUse { name, input, .. } = block {
                if name == "todo_write" {
                    if let Ok(todos) = ide_agent::parse_todos(input) {
                        plan = todos;
                    }
                }
            }
        }
    }
    plan
}

/// The agent's task plan, shown as a checklist above the transcript.
fn render_plan(ui: &mut egui::Ui, plan: &[TodoItem]) {
    let done = plan
        .iter()
        .filter(|item| item.status == TaskStatus::Completed)
        .count();
    theme::card(theme::PANEL_ALT).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::List, 13.0, theme::MUTED);
            ui.label(
                egui::RichText::new("Plan")
                    .strong()
                    .size(12.0)
                    .color(theme::TEXT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{done}/{}", plan.len()))
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
        });
        ui.add_space(2.0);
        for item in plan {
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
                let center = rect.center();
                match item.status {
                    TaskStatus::Completed => {
                        icons::paint(ui.painter(), center, 13.0, theme::MUTED, icons::Icon::Check)
                    }
                    TaskStatus::InProgress => {
                        ui.painter().circle_filled(center, 4.0, theme::ACCENT);
                    }
                    TaskStatus::Pending => {
                        ui.painter().circle_stroke(
                            center,
                            4.0,
                            egui::Stroke::new(1.2_f32, theme::BORDER),
                        );
                    }
                }
                let color = match item.status {
                    TaskStatus::Completed => theme::MUTED,
                    TaskStatus::InProgress => theme::TEXT,
                    TaskStatus::Pending => theme::MUTED,
                };
                let mut text = egui::RichText::new(item.display()).size(12.5).color(color);
                if item.status == TaskStatus::Completed {
                    text = text.strikethrough();
                }
                ui.label(text);
            });
        }
    });
    ui.add_space(5.0);
}

/// A collapsible row whose disclosure caret sits at the **end** of the label
/// (egui's built-in `CollapsingHeader` puts it on the left). The open/closed
/// state persists by `id_salt`.
fn collapsible_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    text: &str,
    size: f32,
    add_body: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.make_persistent_id(id_salt);
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), egui::Sense::click());
    if response.clicked() {
        state.toggle(ui);
    }
    let openness = state.openness(ui.ctx());
    let color = if response.hovered() {
        theme::TEXT
    } else {
        theme::MUTED
    };
    let text_left = rect.left_center() + egui::vec2(2.0, 0.0);
    let font = egui::FontId::proportional(size);
    let text_width = ui
        .fonts(|fonts| fonts.layout_no_wrap(text.to_owned(), font.clone(), color))
        .size()
        .x;
    ui.painter()
        .text(text_left, egui::Align2::LEFT_CENTER, text, font, color);
    // The disclosure caret, right after the label text (not the row edge).
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(text_left.x + text_width + 9.0, rect.center().y),
        egui::vec2(12.0, 12.0),
    );
    let icon_response = response.clone().with_new_rect(icon_rect);
    egui::collapsing_header::paint_default_icon(ui, openness, &icon_response);
    if state.is_open() {
        state.show_body_indented(&response, ui, |ui| add_body(ui));
    }
    state.store(ui.ctx());
}

/// One diff line: a full-width background highlight for adds/removes, with the/// text left in the normal foreground colour (the line is coloured, not the
/// glyphs). Wraps like the rest of the panel.
fn diff_line(
    ui: &mut egui::Ui,
    prefix: char,
    text: &str,
    bg: Option<egui::Color32>,
    color: egui::Color32,
) {
    let available = ui.available_width().max(40.0);
    let job = egui::text::LayoutJob::simple(
        format!("{prefix} {text}"),
        egui::FontId::monospace(11.5),
        color,
        available - 6.0,
    );
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let height = galley.size().y.max(17.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(available, height), egui::Sense::hover());
    if let Some(fill) = bg {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(2), fill);
    }
    ui.painter()
        .galley(rect.left_top() + egui::vec2(3.0, 0.0), galley, color);
}

/// Render the full conversation. User turns are right-aligned with a soft
/// highlight; assistant turns are plain and left-aligned, with a collapsible
/// `Thought` block, the step's grouped tool calls, and a metadata footer.
fn render_chat(
    ui: &mut egui::Ui,
    messages: &[Message],
    images: &mut HashMap<u64, ImageAttachment>,
    open: &mut Option<String>,
) -> Option<ImageAttachment> {
    let mut results: HashMap<String, (String, bool)> = HashMap::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolResult {
                id,
                content,
                is_error,
            } = block
            {
                results.insert(id.0.clone(), (content.clone(), *is_error));
            }
        }
    }

    // Only the **last** assistant message of each turn shows the model/tok/s
    // footer; the intermediate steps of the tool loop stay clean.
    let mut turn_end = vec![false; messages.len()];
    {
        let mut seen = false;
        for i in (0..messages.len()).rev() {
            match messages[i].role {
                Role::User => seen = false,
                Role::Assistant if !seen => {
                    turn_end[i] = true;
                    seen = true;
                }
                _ => {}
            }
        }
    }

    let mut opened = None;
    for (index, message) in messages.iter().enumerate() {
        match message.role {
            Role::User => {
                if let Some(image) = render_user_message(ui, message, images) {
                    opened = Some(image);
                }
            }
            Role::Assistant => {
                render_assistant_message(ui, index, message, &results, turn_end[index], open);
            }
            Role::Tool | Role::System => {}
        }
    }
    opened
}

/// A user turn: right-aligned, with a soft panel highlight and no role label.
fn render_user_message(
    ui: &mut egui::Ui,
    message: &Message,
    images: &mut HashMap<u64, ImageAttachment>,
) -> Option<ImageAttachment> {
    let text = message.text_content();
    let mut opened = None;
    let full = ui.available_width();
    let max_w = (full * 0.82).max(160.0);
    // Measure the natural width so the bubble only takes as much as it needs.
    let natural = if text.trim().is_empty() {
        0.0
    } else {
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &text,
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(13.5),
                color: theme::TEXT,
                ..Default::default()
            },
        );
        job.wrap.max_width = f32::INFINITY;
        ui.fonts(|fonts| fonts.layout_job(job)).size().x
    };
    let width = if message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }))
    {
        max_w
    } else {
        natural.min(max_w).max(120.0)
    };
    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
        egui::Frame::NONE
            .fill(theme::PANEL_ALT)
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                // A definite-width, left-to-right child forces the text to wrap
                // (the inherited right-to-left layout would not wrap a label).
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(width);
                        if !text.trim().is_empty() {
                            ui.label(egui::RichText::new(&text).size(13.5).color(theme::TEXT));
                        }
                        let mut first = text.trim().is_empty();
                        for block in &message.content {
                            if let ContentBlock::Image { media_type, data } = block {
                                if !first {
                                    ui.add_space(6.0);
                                }
                                first = false;
                                let key = image_key(media_type, data);
                                if !images.contains_key(&key) {
                                    // Keep the cache bounded across long chats/session switches.
                                    if images.len() > 24 {
                                        images.clear();
                                    }
                                    images.insert(
                                        key,
                                        ImageAttachment::from_base64(media_type, data),
                                    );
                                }
                                let Some(entry) = images.get_mut(&key) else {
                                    continue;
                                };
                                if entry.width == 0 || entry.height == 0 {
                                    continue;
                                }
                                let (width, height) = (entry.width as f32, entry.height as f32);
                                let scale = (300.0 / width).min(180.0 / height);
                                let size = egui::vec2(width * scale, height * scale);
                                if let Some(texture) = entry.texture(ui.ctx()).cloned() {
                                    let response = ui.add(
                                        egui::Image::new(&texture)
                                            .fit_to_exact_size(size)
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .sense(egui::Sense::click()),
                                    );
                                    if response.clicked() {
                                        opened = Some(entry.clone());
                                    }
                                    response.on_hover_text("Click to expand");
                                }
                            }
                        }
                    },
                );
            });
    });
    ui.add_space(12.0);
    opened
}

/// An assistant turn: a collapsible `Thought` block, the response text, the
/// step's tool calls behind one header, and a `model · time · tok/s` footer.
fn render_assistant_message(
    ui: &mut egui::Ui,
    index: usize,
    message: &Message,
    results: &HashMap<String, (String, bool)>,
    show_footer: bool,
    open: &mut Option<String>,
) {
    let text = message.text_content();
    let meta = message.meta.as_ref();

    // Model reasoning, collapsed by default.
    if let Some(reasoning) = meta.and_then(|meta| meta.reasoning.as_deref()) {
        if !reasoning.trim().is_empty() {
            let secs = meta.map(|meta| meta.elapsed_ms / 1000).unwrap_or(0);
            collapsible_row(
                ui,
                ("thought", index),
                &format!("Thought  {secs}s"),
                11.5,
                |ui| {
                    ui.label(
                        egui::RichText::new(reasoning)
                            .italics()
                            .size(11.5)
                            .color(theme::MUTED),
                    );
                },
            );
            ui.add_space(4.0);
        }
    }

    if !text.trim().is_empty() {
        markdown::render(ui, &text);
        ui.add_space(4.0);
    }

    let tools: Vec<(&str, &str, &serde_json::Value)> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, input } if name != "todo_write" => {
                Some((id.0.as_str(), name.as_str(), input))
            }
            _ => None,
        })
        .collect();
    if !tools.is_empty() {
        render_tool_group(ui, index, &tools, results, open);
    }

    if show_footer {
        if let Some(footer) = meta.and_then(message_footer) {
            ui.add_space(2.0);
            ui.label(egui::RichText::new(footer).color(theme::MUTED).size(10.5));
        }
    }
    ui.add_space(12.0);
}

/// All tool calls from one assistant step, behind a single `Used N …` header.
fn render_tool_group(
    ui: &mut egui::Ui,
    index: usize,
    tools: &[(&str, &str, &serde_json::Value)],
    results: &HashMap<String, (String, bool)>,
    open: &mut Option<String>,
) {
    let mut kinds: Vec<String> = Vec::new();
    for (_, name, _) in tools {
        let kind = tool_group_kind(name);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let header = format!("Used {}  {}", tools.len(), kinds.join(", "));
    collapsible_row(ui, ("tool-group", index), &header, 12.0, |ui| {
        for (id, name, input) in tools {
            tool_row(ui, id, name, input, results, open);
        }
    });
    ui.add_space(4.0);
}

/// One summary row inside a tool group: icon, verb, target and (for file edits)
/// the added/removed line counts. The result is shown on hover.
fn tool_row(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    input: &serde_json::Value,
    results: &HashMap<String, (String, bool)>,
    open: &mut Option<String>,
) {
    let (verb, target) = describe_tool(name, input);
    let icon = icons::Icon::for_file(&target);
    let stats = tool_file_stats(name, input, results.get(id));
    // File-touching tools let the target be clicked to open it in the editor.
    let is_file = matches!(
        name,
        "read_file" | "write_file" | "replace_in_file" | "read_symbol"
    ) && !target.is_empty()
        && target != ".";
    let response = ui
        .horizontal(|ui| {
            icons::icon(ui, icon, 13.0, theme::MUTED);
            ui.label(
                egui::RichText::new(&verb)
                    .strong()
                    .size(11.5)
                    .color(theme::TEXT),
            );
            if !target.is_empty() {
                let text = truncate_chars(&target, 60);
                if is_file {
                    // A hand-painted click target so it stays muted until hover
                    // (a `Label` with a click sense would paint at full contrast).
                    let font = egui::FontId::proportional(11.0);
                    let size = ui
                        .fonts(|fonts| {
                            fonts.layout_no_wrap(text.clone(), font.clone(), theme::MUTED)
                        })
                        .size();
                    let (rect, label) = ui.allocate_exact_size(size, egui::Sense::click());
                    let color = if label.hovered() {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    };
                    let galley = ui.fonts(|fonts| fonts.layout_no_wrap(text, font, color));
                    ui.painter().galley(rect.left_top(), galley, color);
                    if label.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if label.on_hover_text("Open in editor").clicked() {
                        *open = Some(target.clone());
                    }
                } else {
                    ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.0));
                }
            }
            if let Some((added, removed)) = stats {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("-{removed}"))
                            .color(theme::DANGER)
                            .size(11.0),
                    );
                    ui.label(
                        egui::RichText::new(format!("+{added}"))
                            .color(theme::SYN_STRING)
                            .size(11.0),
                    );
                });
            }
        })
        .response;
    if let Some((content, is_error)) = results.get(id) {
        let prefix = if *is_error { "error: " } else { "" };
        response.on_hover_text(truncate(&format!("{prefix}{content}"), 1500));
    }
}

/// `(added, removed)` line counts for file-editing tools.
///
/// Counts come from the tool's own input, but two refinements keep them honest:
/// a row only claims a line change when the edit **succeeded** (a failed or
/// denied write shows nothing), and `replace_in_file` multiplies by the
/// occurrence count the tool reported, so `all: true` over several matches adds
/// up instead of counting one block.
fn tool_file_stats(
    name: &str,
    input: &serde_json::Value,
    result: Option<&(String, bool)>,
) -> Option<(usize, usize)> {
    let (content, is_error) = result?;
    if *is_error {
        return None;
    }
    let lines = |text: &str| text.lines().count();
    match name {
        "write_file" => {
            let body = input.get("content").and_then(|v| v.as_str())?;
            Some((lines(body), 0))
        }
        "replace_in_file" => {
            let old = input.get("old").and_then(|v| v.as_str())?;
            let new = input.get("new").and_then(|v| v.as_str())?;
            let count = replaced_occurrences(content).unwrap_or(1).max(1);
            Some((lines(new) * count, lines(old) * count))
        }
        _ => None,
    }
}

/// The occurrence count a `replace_in_file` result reported:
/// `replaced 3 occurrence(s) in …` → `3`.
fn replaced_occurrences(result: &str) -> Option<usize> {
    result
        .strip_prefix("replaced ")?
        .split_once(' ')?
        .0
        .parse()
        .ok()
}

/// A short, human label for the tool kind used in the `Used N …` header.
fn tool_group_kind(name: &str) -> String {
    match name {
        "read_file" | "read_symbol" => "Read".into(),
        "write_file" | "replace_in_file" => "Edit".into(),
        "list_dir" | "find_files" => "List".into(),
        "search_symbols" => "Search".into(),
        "read_skill" => "Skill".into(),
        "remember" | "forget" | "read_note" | "search_memory" => "Memory".into(),
        "task" => "Task".into(),
        "todo_write" => "Plan".into(),
        other => other
            .split_once("__")
            .map(|(_, tool)| tool.to_string())
            .unwrap_or_else(|| other.to_string()),
    }
}

/// The `model · time · tok/s` line shown under an assistant turn.
fn message_footer(meta: &MessageMeta) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(model) = &meta.model {
        if !model.trim().is_empty() {
            parts.push(short_model(model));
        }
    }
    if meta.elapsed_ms > 0 {
        parts.push(fmt_duration(meta.elapsed_ms));
    }
    if let Some(tps) = meta.tokens_per_second() {
        parts.push(format!("{tps:.0} tok/s"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// `4.2s` or `1m 05s`.
fn fmt_duration(ms: u64) -> String {
    let secs = ms as f64 / 1000.0;
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let minutes = (secs / 60.0).floor() as u64;
        let rest = (secs % 60.0).round() as u64;
        format!("{minutes}m {rest:02}s")
    }
}

/// The live "generating" block: reasoning, tool activity, streaming text and a
/// live tokens-per-second estimate under it. No card; it floats like the rest.
fn render_live(
    ui: &mut egui::Ui,
    reasoning: &str,
    streaming: &str,
    activity: &[Activity],
    elapsed: u64,
    model: &str,
    retrying: Option<&str>,
) {
    if !reasoning.trim().is_empty() {
        collapsible_row(
            ui,
            "live-thought",
            &format!("Thought  {elapsed}s"),
            11.5,
            |ui| {
                ui.label(
                    egui::RichText::new(truncate(reasoning, 4000))
                        .italics()
                        .size(11.5)
                        .color(theme::MUTED),
                );
            },
        );
        ui.add_space(4.0);
    }

    for row in activity {
        let (status, color) = match row.done {
            Some(true) => (icons::Icon::Check, theme::SYN_STRING),
            Some(false) => (icons::Icon::Close, theme::DANGER),
            None => (icons::Icon::Dot, theme::WARN),
        };
        ui.horizontal(|ui| {
            icons::icon(ui, status, 13.0, color);
            ui.label(
                egui::RichText::new(format!("{}  {}", row.verb, row.target))
                    .size(11.5)
                    .color(theme::TEXT),
            );
        });
    }

    ui.add_space(2.0);
    if let Some(reason) = retrying {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Dot, 12.0, theme::WARN);
            ui.label(
                egui::RichText::new(format!("Retrying · {}", truncate(reason, 120)))
                    .color(theme::WARN)
                    .size(12.0),
            );
        });
    } else if streaming.trim().is_empty() {
        ui.label(
            egui::RichText::new("thinking…")
                .color(theme::MUTED)
                .italics()
                .size(13.0),
        );
    } else {
        markdown::render(ui, streaming);
        // A live estimate: ~4 chars per token over the elapsed time.
        let tps = if elapsed > 0 {
            (streaming.chars().count() as f64 / 4.0) / elapsed as f64
        } else {
            0.0
        };
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(format!("{tps:.0} tok/s"))
                .color(theme::MUTED)
                .size(10.5),
        );
    }

    ui.add_space(4.0);
    let mut footer = String::new();
    if !model.trim().is_empty() {
        footer.push_str(&short_model(model));
    }
    if !footer.is_empty() {
        footer.push_str(" · ");
    }
    footer.push_str(&format!("{elapsed}s · esc to interrupt"));
    ui.label(egui::RichText::new(footer).color(theme::MUTED).size(10.5));
    ui.add_space(12.0);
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

/// Fetch the latest release tag from the GitHub API for `owner/name`.
async fn fetch_latest_tag(repo: &str) -> Result<String, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let response = reqwest::Client::new()
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            concat!("rush-ide/", env!("CARGO_PKG_VERSION")),
        )
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", response.status()));
    }
    let value: serde_json::Value = response.json().await.map_err(|err| err.to_string())?;
    value
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "release has no tag_name".to_string())
}

/// OpenRouter's public catalogue has context windows, modalities and supported
/// parameters for hundreds of models. It needs no key and is used as a general
/// metadata source; entries are also keyed by normalized model name so direct
/// providers (Anthropic, OpenAI, …) can match.
async fn fetch_openrouter_metadata() -> Result<Vec<(String, ModelMeta)>, String> {
    let response = reqwest::Client::new()
        .get("https://openrouter.ai/api/v1/models")
        .header(
            reqwest::header::USER_AGENT,
            concat!("rush-ide/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("OpenRouter returned HTTP {}", response.status()));
    }
    let value: serde_json::Value = response.json().await.map_err(|err| err.to_string())?;
    Ok(parse_openrouter_models(&value))
}

fn parse_openrouter_models(value: &serde_json::Value) -> Vec<(String, ModelMeta)> {
    let strings = |node: Option<&serde_json::Value>| -> Vec<String> {
        node.and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let Some(items) = value.get("data").and_then(serde_json::Value::as_array) else {
        return out;
    };
    for item in items {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let context = item
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                item.pointer("/top_provider/context_length")
                    .and_then(serde_json::Value::as_u64)
            })
            .map(|tokens| tokens as u32);
        let max_output = item
            .pointer("/top_provider/max_completion_tokens")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                item.get("max_completion_tokens")
                    .and_then(serde_json::Value::as_u64)
            })
            .map(|tokens| tokens as u32);
        let input = strings(item.pointer("/architecture/input_modalities"));
        let output = strings(item.pointer("/architecture/output_modalities"));
        let params: Vec<&str> = item
            .get("supported_parameters")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(serde_json::Value::as_str).collect())
            .unwrap_or_default();
        // Prices are USD-per-token strings; `-1` means "unknown".
        let price = |key: &str| -> Option<f64> {
            item.pointer(&format!("/pricing/{key}"))
                .and_then(serde_json::Value::as_str)
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|price| *price >= 0.0)
        };
        let meta = ModelMeta {
            context_tokens: context,
            max_output_tokens: max_output,
            input,
            output,
            tools: params.contains(&"tools"),
            reasoning: params.contains(&"reasoning") || params.contains(&"include_reasoning"),
            prompt_price: price("prompt"),
            completion_price: price("completion"),
        };
        out.push((format!("openrouter/{id}"), meta.clone()));
        out.push((format!("model/{}", normalize_model(id)), meta));
    }
    out
}

/// Best-effort capabilities for a model when no catalogue entry matches.
fn estimated_model_meta(model: &str) -> ModelMeta {
    let lower = model.to_ascii_lowercase();
    let o_series = lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("o5");
    let mut meta = ModelMeta {
        context_tokens: ide_core::config::estimated_context(model),
        ..Default::default()
    };
    if lower.contains("dall-e")
        || lower.contains("gpt-image")
        || lower.contains("flux")
        || lower.contains("stable-diffusion")
    {
        meta.input = vec!["text".into()];
        meta.output = vec!["image".into()];
    } else if lower.contains("claude") {
        meta.input = vec!["text".into(), "image".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = true;
    } else if lower.contains("gemini") {
        meta.input = vec![
            "text".into(),
            "image".into(),
            "audio".into(),
            "video".into(),
        ];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = true;
    } else if lower.contains("gpt") || o_series {
        meta.input = vec!["text".into(), "image".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
        meta.reasoning = o_series;
    } else if lower.contains("grok")
        || lower.contains("llama")
        || lower.contains("qwen")
        || lower.contains("mistral")
        || lower.contains("gemma")
    {
        meta.input = vec!["text".into()];
        meta.output = vec!["text".into()];
        meta.tools = true;
    } else {
        meta.input = vec!["text".into()];
        meta.output = vec!["text".into()];
    }
    meta
}

/// Compact metadata line for the Manage-models list.
fn meta_summary(meta: &ModelMeta) -> String {
    let mut parts = Vec::new();
    if let Some(tokens) = meta.context_tokens {
        parts.push(format_tokens(tokens));
    }
    if !meta.input.is_empty() {
        parts.push(format!("in {}", meta.input.join("+")));
    }
    if !meta.output.is_empty() && meta.output != vec!["text".to_string()] {
        parts.push(format!("out {}", meta.output.join("+")));
    }
    if meta.tools {
        parts.push("tools".into());
    }
    if meta.reasoning {
        parts.push("reasoning".into());
    }
    parts.join(" · ")
}

/// Split a version or tag (`v1.2.3`) into numeric components.
fn parse_version(text: &str) -> Vec<u64> {
    text.trim()
        .trim_start_matches(['v', 'V'])
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Whether release `candidate` is newer than the running `current` version.
fn is_newer_version(candidate: &str, current: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

/// Paint a visible focus ring around the keyboard-focused widget, whatever it
/// is. Many of the app's controls are custom-painted (chat/tool tabs, file and
/// session rows, composer labels) and give no visual focus hint of their own, so
/// one foreground pass covers every surface for a keyboard-only walkthrough.
fn paint_focus_ring(ctx: &egui::Context, skip: &[egui::Id]) {
    let Some(id) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    if skip.contains(&id) {
        return;
    }
    let Some(response) = ctx.read_response(id) else {
        return;
    };
    let rect = response.rect;
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("rush-focus-ring"),
    ));
    painter.rect_stroke(
        rect.expand(2.0),
        egui::CornerRadius::same(6),
        egui::Stroke::new(2.0_f32, theme::ACCENT),
        egui::StrokeKind::Outside,
    );
}

/// File names under `root` that contain `query` (case-insensitive), capped at
/// `limit`. Skips ignored/hidden directories; bounded so it stays snappy.
fn find_files(root: &Path, query: &str, limit: usize, extra_ignore: &[String]) -> Vec<PathBuf> {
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

/// Empty chat state with prompt starters (the "hardest screen in AI products").
fn render_empty_state(ui: &mut egui::Ui, provider_ready: bool) -> Option<EmptyChoice> {
    if !provider_ready {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("Connect a model provider")
                    .strong()
                    .size(15.0),
            );
            ui.label(
                egui::RichText::new("Add an API key to start using the agent.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        });
        ui.add_space(10.0);
        if ui
            .add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(egui::RichText::new("Connect a provider").size(12.5)),
            )
            .clicked()
        {
            return Some(EmptyChoice::Connect);
        }
        return None;
    }

    let mut chosen = None;

    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new("What should the agent do?")
                .strong()
                .size(15.0),
        );
        ui.label(
            egui::RichText::new("Delegate a task; it plans, edits, and reports back.")
                .color(theme::MUTED)
                .size(12.0),
        );
    });
    ui.add_space(10.0);

    let starters = [
        "Explain how this codebase is structured",
        "Fix the failing tests",
        "Review my uncommitted changes",
        "Add tests for the active file",
        "Find and remove dead code",
    ];
    for starter in starters {
        if ui
            .add_sized(
                [ui.available_width(), 26.0],
                egui::Button::new(egui::RichText::new(starter).size(12.5)),
            )
            .clicked()
        {
            chosen = Some(starter.to_string());
        }
    }

    chosen.map(EmptyChoice::Starter)
}

/// Classify a tool call for the approval dialog (tiered permission gates).
fn approval_tier(tool: &str) -> (&'static str, egui::Color32) {
    let destructive = ["delete", "remove", "shell", "exec", "command"]
        .iter()
        .any(|needle| tool.contains(needle));
    if destructive {
        ("Destructive", theme::DANGER)
    } else {
        ("Write", theme::INFO)
    }
}

/// Turn a tool name + input into a human sentence fragment ("Read src/main.rs").
fn describe_tool(name: &str, input: &serde_json::Value) -> (String, String) {
    let path = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
    match name {
        "read_file" => ("Read".into(), path.into()),
        "write_file" => ("Wrote".into(), path.into()),
        "list_dir" => (
            "Listed".into(),
            if path.is_empty() {
                ".".into()
            } else {
                path.into()
            },
        ),
        "replace_in_file" => ("Edited".into(), path.into()),
        "todo_write" => ("Planned".into(), String::new()),
        "task" => {
            let desc = input
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let target = if desc.is_empty() {
                input
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(|p| truncate_chars(p, 48))
                    .unwrap_or_default()
            } else {
                desc.to_string()
            };
            ("Delegated".into(), target)
        }
        _ => match name.split_once("__") {
            Some((server, tool)) => (server.to_string(), tool.to_string()),
            None => (name.to_string(), path.to_string()),
        },
    }
}

/// A session as Markdown: a title header and each message by role.
fn session_markdown(session: &ide_core::Session) -> String {
    let mut out = format!("# {}\n\n", session.title.trim());
    for message in &session.messages {
        let role = match message.role {
            ide_core::message::Role::User => "User",
            ide_core::message::Role::Assistant => "Assistant",
            ide_core::message::Role::System => "System",
            ide_core::message::Role::Tool => "Tool",
        };
        out.push_str(&format!("## {role}\n\n"));
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => {
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    out.push_str(&format!(
                        "**tool `{name}`**\n\n```json\n{}\n```\n\n",
                        serde_json::to_string_pretty(input).unwrap_or_default()
                    ));
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    let label = if *is_error {
                        "tool error"
                    } else {
                        "tool result"
                    };
                    out.push_str(&format!("*{label}*\n\n```\n{content}\n```\n\n"));
                }
                ContentBlock::Image { .. } => {
                    out.push_str("*image*\n\n");
                }
            }
        }
    }
    out
}

/// Built-in default key spec for an action.
fn default_binding(action: &str) -> &'static str {
    match action {
        "save" => "ctrl+s",
        "close" => "ctrl+w",
        "palette" => "ctrl+p",
        "find" => "ctrl+f",
        "send" => "ctrl+enter",
        "terminal" => "ctrl+`",
        _ => "",
    }
}

/// Parse a key spec like `ctrl+shift+p` into `(key, ctrl, shift, alt)`.
fn parse_key_spec(spec: &str) -> Option<(egui::Key, bool, bool, bool)> {
    let (mut ctrl, mut shift, mut alt) = (false, false, false);
    let mut key = None;
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" | "option" => alt = true,
            "" => {}
            other => key = key_from_name(other),
        }
    }
    key.map(|key| (key, ctrl, shift, alt))
}

fn key_from_name(name: &str) -> Option<egui::Key> {
    use egui::Key;
    Some(match name {
        "a" => Key::A,
        "b" => Key::B,
        "c" => Key::C,
        "d" => Key::D,
        "e" => Key::E,
        "f" => Key::F,
        "g" => Key::G,
        "h" => Key::H,
        "i" => Key::I,
        "j" => Key::J,
        "k" => Key::K,
        "l" => Key::L,
        "m" => Key::M,
        "n" => Key::N,
        "o" => Key::O,
        "p" => Key::P,
        "q" => Key::Q,
        "r" => Key::R,
        "s" => Key::S,
        "t" => Key::T,
        "u" => Key::U,
        "v" => Key::V,
        "w" => Key::W,
        "x" => Key::X,
        "y" => Key::Y,
        "z" => Key::Z,
        "0" => Key::Num0,
        "1" => Key::Num1,
        "2" => Key::Num2,
        "3" => Key::Num3,
        "4" => Key::Num4,
        "5" => Key::Num5,
        "6" => Key::Num6,
        "7" => Key::Num7,
        "8" => Key::Num8,
        "9" => Key::Num9,
        "enter" | "return" => Key::Enter,
        "`" | "backquote" | "backtick" => Key::Backtick,
        "." | "period" => Key::Period,
        "," | "comma" => Key::Comma,
        "space" => Key::Space,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

/// Whether the current input matches a key spec.
fn key_spec_matches(ctx: &egui::Context, spec: &str) -> bool {
    let Some((key, ctrl, shift, alt)) = parse_key_spec(spec) else {
        return false;
    };
    ctx.input(|i| {
        i.key_pressed(key)
            && i.modifiers.ctrl == ctrl
            && i.modifiers.shift == shift
            && i.modifiers.alt == alt
    })
}

/// Canonicalise a key spec so `Shift+Ctrl+S` and `ctrl+shift+s` compare equal.
/// Modifiers are lowercased and sorted, then the key name.
fn normalize_spec(spec: &str) -> String {
    let mut mods: Vec<String> = Vec::new();
    let mut key = String::new();
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.push("ctrl".into()),
            "shift" => mods.push("shift".into()),
            "alt" | "option" => mods.push("alt".into()),
            "" => {}
            other => key = other.into(),
        }
    }
    mods.sort();
    mods.dedup();
    if key.is_empty() {
        return String::new();
    }
    mods.push(key);
    mods.join("+")
}

/// Detect shortcut conflicts among `(action, spec)` pairs. Returns one message
/// per shortcut bound to more than one action; empty when all are distinct.
fn keybinding_conflicts(effective: &[(&str, &str)]) -> Vec<String> {
    use std::collections::BTreeMap;
    let mut by: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (action, spec) in effective {
        let norm = normalize_spec(spec);
        if norm.is_empty() {
            continue;
        }
        by.entry(norm).or_default().push(action);
    }
    by.into_iter()
        .filter(|(_, actions)| actions.len() > 1)
        .map(|(spec, actions)| {
            format!(
                "{spec} is bound to more than one action: {}",
                actions.join(", ")
            )
        })
        .collect()
}

/// Parse an imported config JSON, tolerating a BOM.
fn parse_imported_config(text: &str) -> Result<ide_core::config::Config, String> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|err| err.to_string())
}

/// The directory prefix of a relative path (or the file itself at the root),
/// used for "Always allow here". Slash-normalised so matching is portable.
fn path_prefix(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    match normalized.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => normalized,
    }
}

/// Turn a session title into a filesystem-safe file stem.
fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

/// `file.rs  ·  line:col` for a reference location.
fn reference_label(location: &ide_lsp::Location) -> String {
    let name = crate::lsp::uri_to_path(&location.uri)
        .and_then(|path| {
            path.file_name()
                .map(|file| file.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| location.uri.clone());
    format!(
        "{name}   ·   {}:{}",
        location.range.start.line + 1,
        location.range.start.character + 1
    )
}

/// Short display name for a model id (`anthropic/claude-sonnet-4.5` → `claude-sonnet-4.5`).
fn short_model(model: &str) -> String {
    if model.is_empty() {
        return "model".to_string();
    }
    model.rsplit('/').next().unwrap_or(model).to_string()
}

/// Vendor grouping label for a model: `anthropic/claude…` → "Anthropic";
/// direct provider models use the provider's display name.
fn model_vendor(provider: &str, model: &str) -> String {
    if let Some((prefix, _)) = model.split_once('/') {
        if !prefix.is_empty() && prefix != "accounts" {
            return vendor_label(prefix);
        }
    }
    integration_name(provider)
}

fn vendor_label(prefix: &str) -> String {
    match prefix.to_ascii_lowercase().as_str() {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "x-ai" | "xai" => "xAI".into(),
        "google" => "Google".into(),
        "meta-llama" | "meta" => "Meta".into(),
        "mistralai" | "mistral" => "Mistral".into(),
        "deepseek" => "DeepSeek".into(),
        "qwen" => "Qwen".into(),
        "cohere" => "Cohere".into(),
        "nvidia" => "NVIDIA".into(),
        "perplexity" => "Perplexity".into(),
        "amazon" => "Amazon".into(),
        "microsoft" => "Microsoft".into(),
        "nousresearch" => "Nous Research".into(),
        _ => {
            let mut chars = prefix.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Other".into(),
            }
        }
    }
}

/// Human-friendly provider name (`tokenharbor` → `Token Harbor`).
fn pretty_provider(id: &str) -> String {
    match id {
        "tokenharbor" | "token_harbor" => "Token Harbor".into(),
        "opencode" | "open_code" => "OpenCode".into(),
        "openai" => "OpenAI".into(),
        "anthropic" => "Anthropic".into(),
        "openrouter" => "OpenRouter".into(),
        "nvidia" => "Nvidia".into(),
        "ollama" => "Ollama".into(),
        "groq" => "Groq".into(),
        "deepseek" => "DeepSeek".into(),
        "lmstudio" | "lm_studio" => "LM Studio".into(),
        "orcarouter" | "orca_router" => "OrcaRouter".into(),
        other => other
            .split(['-', '_'])
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn is_free(provider: &str, model: &str) -> bool {
    model.to_lowercase().contains("free") || provider == "opencode"
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The pixel width of `text` at `size` in the current UI font.
fn measure_text(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(size),
            theme::MUTED,
        )
        .size()
        .x
}

/// Truncate `text` with an ellipsis so it fits within `max_width` at `size`.
/// Keeps the composer's model label from spilling out of its tray.
fn fit_text(ui: &egui::Ui, text: &str, max_width: f32, size: f32) -> String {
    if measure_text(ui, text, size) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if measure_text(ui, &candidate, size) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// A cubic ease-out for the side-panel slide.
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Write the sample vault used by `RUSH_DEMO_MEMORY` into `project` and `app`.
/// Kept pure (no temp-dir setup) so it can be tested directly.
fn write_demo_memory(project: &Path, app: &Path) {
    use ide_agent::memory::{RememberInput, Vault};

    let project_vault = Vault::new(project);
    let app_vault = Vault::new(app);
    let notes: [(&str, &str, &str, &[&str], &Vault); 7] = [
        (
            "build",
            "How this workspace builds and ships",
            "Cargo workspace; `cargo build --release -p ide-gui` is the fast UI loop. Clear stale release rlibs before packaging.",
            &[],
            &project_vault,
        ),
        (
            "stale-rlibs",
            "Stale release rlibs silently drop ide-core changes",
            "Delete target/release/deps/*ide_core* before a release build.",
            &["build"],
            &project_vault,
        ),
        (
            "editor",
            "Custom rope editor and its perf budget",
            "Viewport-only layout keeps typing at p95 ~2 ms; large files drop highlighting.",
            &[],
            &project_vault,
        ),
        (
            "large-file-mode",
            "Large files go plain above 2M chars",
            "No highlighting or minimap past LARGE_FILE_CHARS.",
            &["editor"],
            &project_vault,
        ),
        (
            "agent",
            "The agent loop, approvals and review",
            "Tools are mode-aware; Ask prompts through the approval gate.",
            &[],
            &project_vault,
        ),
        (
            "provider-rotation",
            "Accounts rotate when a provider returns 429",
            "Free OpenRouter models share a pool; the turn fails when it cools down.",
            &["agent"],
            &project_vault,
        ),
        (
            "past-project",
            "A previous project's conventions",
            "Named projects as plain text; app notes are not injected.",
            &[],
            &app_vault,
        ),
    ];
    for (title, description, body, hubs, vault) in notes.iter() {
        let hubs: Vec<String> = hubs.iter().map(|h| h.to_string()).collect();
        let _ = vault.remember(
            RememberInput {
                title,
                description,
                body,
                hubs: &hubs,
            },
            true,
        );
    }
}

/// Write a small, representative project tree for `RUSH_DEMO_FULL` into `root`
/// (files only — the memory vault is written separately). Never touches the repo.
fn write_demo_project(root: &Path) {
    let files: [(&str, &str); 8] = [
        (
            "Cargo.toml",
            "[package]\nname = \"aurora\"\nversion = \"0.3.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\ntokio = { version = \"1\", features = [\"full\"] }\n",
        ),
        (
            "README.md",
            "# Aurora\n\nA tiny demo workspace seeded by `RUSH_DEMO_FULL` so the explorer,\neditor, agent transcript, review and memory surfaces all have real content.\n\n## Layout\n\n- `src/agent.rs` - the run loop\n- `src/tools.rs` - the tool registry\n- `docs/notes.md` - scratch notes\n",
        ),
        (
            "src/main.rs",
            "mod agent;\nmod tools;\n\nfn main() {\n    let plan = agent::Plan::new(\"ship v0.3\");\n    agent::run(plan, &tools::registry());\n}\n",
        ),
        (
            "src/lib.rs",
            "pub mod agent;\npub mod tools;\n\n/// Roughly four characters per token.\npub fn estimate_tokens(text: &str) -> usize {\n    text.len().div_ceil(4)\n}\n",
        ),
        (
            "src/theme.rs",
            "//! Palette and surface colours for the demo app.\n\npub const ACCENT: u32 = 0x5EEAD4;\npub const PANEL: u32 = 0x171614;\npub const TEXT: u32 = 0xEDEAE6;\n\n/// Apply the palette; `highlight` raises the contrast of the strokes.\npub fn apply(highlight: bool) {\n    let _ = (ACCENT, PANEL, TEXT, highlight);\n}\n",
        ),
        (
            "src/agent.rs",
            "use std::sync::atomic::{AtomicBool, Ordering};\n\n/// One unit of work the agent will attempt.\npub struct Plan {\n    pub goal: String,\n    steps: Vec<String>,\n}\n\nimpl Plan {\n    pub fn new(goal: impl Into<String>) -> Self {\n        Self { goal: goal.into(), steps: Vec::new() }\n    }\n\n    pub fn push(&mut self, step: impl Into<String>) {\n        self.steps.push(step.into());\n    }\n}\n\n/// Run the tool loop until the plan is exhausted or the user stops it.\npub fn run(mut plan: Plan, tools: &[String]) {\n    let cancel = AtomicBool::new(false);\n    while !cancel.load(Ordering::SeqCst) {\n        let Some(step) = plan.steps.pop() else { break };\n        tracing::info!(goal = %plan.goal, step, ?tools, \"running step\");\n    }\n}\n",
        ),
        (
            "src/tools.rs",
            "/// The built-in tool names, in stable order.\npub fn registry() -> Vec<String> {\n    [\"read_file\", \"write_file\", \"list_dir\", \"search_symbols\"]\n        .iter()\n        .map(|name| name.to_string())\n        .collect()\n}\n",
        ),
        (
            "docs/notes.md",
            "# Notes\n\n- Keep the release loop fast: `cargo build --release -p app`.\n- Clear stale rlibs before packaging.\n- The agent is Ask by default; approvals gate mutations.\n",
        ),
    ];
    for (relative, body) in files {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, body);
    }
}

/// Compact token count for the agent header ("1.2k", "842").
fn fmt_tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// Compact USD estimate for the agent header ("$0.05", "<$0.01").
fn fmt_cost(usd: f64) -> String {
    if usd <= 0.0 {
        "$0.00".into()
    } else if usd < 0.01 {
        "<$0.01".into()
    } else if usd < 100.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.0}")
    }
}

/// The header's context ring: a faint track with an accent arc for the filled
/// fraction (turning amber when the window is nearly full). No dependency on a
/// widget — it paints into whatever rect it is given.
fn draw_context_ring(painter: &egui::Painter, rect: egui::Rect, fraction: f32) {
    let center = rect.center();
    let radius = rect.width() * 0.5 - 1.0;
    painter.circle_stroke(center, radius, egui::Stroke::new(1.4_f32, theme::BORDER));
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction <= 0.001 {
        return;
    }
    let color = if fraction >= 0.85 {
        theme::WARN
    } else {
        theme::ACCENT
    };
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = fraction * std::f32::consts::TAU;
    let steps = ((sweep / 0.25).ceil() as usize).max(2);
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = start + sweep * (i as f32 / steps as f32);
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.4_f32, color)));
}

/// A thin progress bar for the context panel.
fn context_bar(ui: &mut egui::Ui, fraction: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 6.0), egui::Sense::hover());
    let radius = egui::CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, theme::PANEL_ALT);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let fill = egui::Rect::from_min_size(
            rect.left_top(),
            egui::vec2(rect.width() * fraction, rect.height()),
        );
        let color = if fraction >= 0.85 {
            theme::WARN
        } else {
            theme::ACCENT
        };
        ui.painter().rect_filled(fill, radius, color);
    }
}

/// Char index for a 1-based (line, column) cursor.
fn char_index(text: &str, (line, column): (usize, usize)) -> usize {
    let mut index = 0;
    for (i, part) in text.split('\n').enumerate() {
        if i + 1 == line {
            return index + (column.saturating_sub(1)).min(part.chars().count());
        }
        index += part.chars().count() + 1;
    }
    text.chars().count()
}

/// Diff `old` → `new` as a single range replacement (common prefix/suffix).
/// `None` when the texts are equal.
fn diff_change(old: &str, new: &str) -> Option<crate::lsp::TextChange> {
    if old == new {
        return None;
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_end = a.len() - suffix;
    let new_end = b.len() - suffix;
    let start = position_in(old, prefix);
    let end = position_in(old, old_end);
    let text: String = b[prefix..new_end].iter().collect();
    Some(crate::lsp::TextChange {
        range: ide_lsp::Range { start, end },
        text,
    })
}

/// LSP position (0-based line, UTF-16 character) for a char index.
fn position_in(text: &str, index: usize) -> ide_lsp::Position {
    let mut line = 0u32;
    let mut character = 0u32;
    if index == 0 {
        return ide_lsp::Position { line, character };
    }
    for (idx, ch) in text.chars().enumerate() {
        if idx == index {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u32;
        }
    }
    ide_lsp::Position { line, character }
}

/// 1-based (line, column) for a char index.
fn line_col_from_index(text: &str, char_index: usize) -> (usize, usize) {
    let mut remaining = char_index;
    for (i, part) in text.split('\n').enumerate() {
        let len = part.chars().count();
        if remaining <= len {
            return (i + 1, remaining + 1);
        }
        remaining -= len + 1;
    }
    let line = text.split('\n').count();
    let column = text
        .rsplit('\n')
        .next()
        .map(|part| part.chars().count())
        .unwrap_or(0);
    (line, column + 1)
}

/// Case-insensitive (ASCII/simple-fold) char equality.
fn chars_eq(a: char, b: char, case_sensitive: bool) -> bool {
    a == b || (!case_sensitive && a.to_lowercase().eq(b.to_lowercase()))
}

/// All non-overlapping matches of `query` in `text`, as char ranges.
fn find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    let hay: Vec<char> = text.chars().collect();
    let needle: Vec<char> = query.chars().collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if (0..needle.len()).all(|k| chars_eq(hay[i + k], needle[k], case_sensitive)) {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// One row in the completion popup.
fn completion_row(ui: &mut egui::Ui, label: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), theme::ELEVATED);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::monospace(12.0),
        theme::TEXT,
    );
    response.clicked()
}

/// A completion row with an optional type `detail` (right-aligned) and hover
/// documentation. Returns the row's response for click/hover handling.
fn completion_row_detail(
    ui: &mut egui::Ui,
    label: &str,
    detail: Option<&str>,
    docs: Option<&str>,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), theme::ELEVATED);
    }
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::monospace(12.0),
        theme::TEXT,
    );
    if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            detail,
            egui::FontId::proportional(11.0),
            theme::MUTED,
        );
    }
    match docs.filter(|docs| !docs.is_empty()) {
        Some(docs) => response.on_hover_text(docs),
        None => response,
    }
}

/// Line numbers and problem dots in the editor's left gutter, plus a subtle
/// highlight on the cursor's line. Uses the text galley's rows so wrapped lines
/// stay aligned (only the first row of a logical line is numbered).
fn paint_editor_gutter(
    ui: &egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    cursor_line: usize,
    error_lines: &HashSet<usize>,
    warn_lines: &HashSet<usize>,
) {
    let painter = ui.painter();
    let origin = output.galley_pos;
    let clip = output.text_clip_rect;
    let mut line = 0usize;
    let mut starts_line = true;

    for row in &output.galley.rows {
        let y = origin.y + row.rect.top();
        if y > clip.bottom() {
            break;
        }
        if starts_line {
            let visible = y + row.rect.height() >= clip.top();
            if visible {
                if line == cursor_line {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(origin.x - 50.0, y),
                            egui::pos2(clip.right(), y + row.rect.height()),
                        ),
                        egui::CornerRadius::same(0),
                        egui::Color32::from_white_alpha(6),
                    );
                }
                let problem = if error_lines.contains(&line) {
                    Some(theme::DANGER)
                } else if warn_lines.contains(&line) {
                    Some(theme::WARN)
                } else {
                    None
                };
                painter.text(
                    egui::pos2(origin.x - 10.0, y),
                    egui::Align2::RIGHT_TOP,
                    (line + 1).to_string(),
                    egui::FontId::monospace(10.5),
                    problem.unwrap_or(theme::MUTED),
                );
                if let Some(color) = problem {
                    painter.circle_filled(egui::pos2(origin.x - 44.0, y + 6.0), 2.0, color);
                }
            }
            line += 1;
        }
        starts_line = row.ends_with_newline;
    }
}

/// A scaled-down overview of the file, with problem lines tinted and a viewport
/// box showing what is currently visible.
#[allow(clippy::too_many_arguments)]
fn draw_minimap(
    ui: &mut egui::Ui,
    text: &str,
    size: egui::Vec2,
    scroll_y: f32,
    viewport_height: f32,
    content_height: f32,
    error_lines: &HashSet<usize>,
    warn_lines: &HashSet<usize>,
) -> Option<f32> {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(4), theme::BG);
    let inner = rect.shrink(4.0);
    if inner.height() <= 0.0 {
        return None;
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let total = lines.len().max(1);
    let step = (inner.height() / total as f32).clamp(0.4, 2.0);
    let max_len = lines
        .iter()
        .map(|line| line.trim_end().chars().count())
        .max()
        .unwrap_or(1)
        .max(1) as f32;

    for (index, line) in lines.iter().enumerate() {
        let y = inner.top() + index as f32 * step;
        if y > inner.bottom() {
            break;
        }
        let len = line.trim_end().chars().count();
        if len == 0 {
            continue;
        }
        let width = (len as f32 / max_len) * (inner.width() - 2.0);
        let color = if error_lines.contains(&index) {
            theme::DANGER
        } else if warn_lines.contains(&index) {
            theme::WARN
        } else {
            theme::BORDER
        };
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(inner.left(), y),
                egui::vec2(width.max(1.0), step.max(1.0)),
            ),
            egui::CornerRadius::same(0),
            color,
        );
    }

    // Only draw the viewport box when the document is actually scrollable.
    // Otherwise (a short file that fits in the editor) `viewport/content`
    // clamps to 1.0 and the box would paint the whole strip as if every line
    // were visible.
    if content_height > 0.0 && content_height > viewport_height + 1.0 {
        let top = (scroll_y / content_height).clamp(0.0, 1.0);
        let height = (viewport_height / content_height).clamp(0.0, 1.0);
        let y = inner.top() + top * inner.height();
        let h = (height * inner.height()).max(6.0);
        painter.rect(
            egui::Rect::from_min_size(egui::pos2(rect.left(), y), egui::vec2(rect.width(), h)),
            egui::CornerRadius::same(3),
            egui::Color32::from_white_alpha(8),
            egui::Stroke::new(1.0_f32, theme::MUTED),
            egui::StrokeKind::Inside,
        );
    }

    if response.clicked() || response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let viewport_frac = if content_height > 0.0 {
                (viewport_height / content_height).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut frac = ((pointer.y - inner.top()) / inner.height()).clamp(0.0, 1.0);
            frac = (frac - viewport_frac * 0.5).clamp(0.0, 1.0);
            return Some(frac);
        }
    }
    None
}

/// `(errors, warnings)` for the editor's Problems summary.
fn diagnostics_counts(items: &[ide_lsp::Diagnostic]) -> (usize, usize) {
    let mut errors = 0;
    let mut warnings = 0;
    for diagnostic in items {
        match diagnostic.severity() {
            ide_lsp::Severity::Error => errors += 1,
            ide_lsp::Severity::Warning => warnings += 1,
            _ => {}
        }
    }
    (errors, warnings)
}

/// One clickable row in the expanded model picker.
fn model_row(ui: &mut egui::Ui, provider: &str, model: &str, selected: bool, effort: &str) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
    let bg = if selected {
        theme::ELEVATED
    } else if response.hovered() {
        theme::PANEL_ALT
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), bg);
    }

    let painter = ui.painter();
    let y = rect.center().y;
    let mut x = rect.left() + 10.0;
    if selected {
        icons::paint(
            painter,
            egui::pos2(x + 6.0, y),
            12.0,
            theme::ACCENT,
            icons::Icon::Check,
        );
        x += 20.0;
    }

    let name = short_model(model);
    let name_galley = painter.layout_no_wrap(name, egui::FontId::proportional(12.5), theme::TEXT);
    let name_size = name_galley.size();
    painter.galley(
        egui::pos2(x, y - name_size.y / 2.0),
        name_galley,
        theme::TEXT,
    );
    x += name_size.x + 10.0;

    let provider_galley = painter.layout_no_wrap(
        pretty_provider(provider),
        egui::FontId::proportional(11.0),
        theme::MUTED,
    );
    let provider_size = provider_galley.size();
    painter.galley(
        egui::pos2(x, y - provider_size.y / 2.0),
        provider_galley,
        theme::MUTED,
    );
    x += provider_size.x + 8.0;

    if is_free(provider, model) {
        let tag_galley = painter.layout_no_wrap(
            "Free".to_string(),
            egui::FontId::proportional(9.5),
            theme::MUTED,
        );
        let tag_size = tag_galley.size();
        let tag_rect =
            egui::Rect::from_min_size(egui::pos2(x, y - 8.0), egui::vec2(tag_size.x + 10.0, 16.0));
        painter.rect_filled(tag_rect, egui::CornerRadius::same(4), theme::PANEL_ALT);
        painter.galley(
            egui::pos2(x + 5.0, y - tag_size.y / 2.0),
            tag_galley,
            theme::MUTED,
        );
    }

    if selected {
        let chevron_x = rect.right() - 9.0;
        icons::paint(
            painter,
            egui::pos2(chevron_x, y),
            10.0,
            theme::MUTED,
            icons::Icon::ChevronRight,
        );
        let effort_galley = painter.layout_no_wrap(
            effort.to_string(),
            egui::FontId::proportional(11.0),
            theme::MUTED,
        );
        let effort_size = effort_galley.size();
        painter.galley(
            egui::pos2(chevron_x - 8.0 - effort_size.x, y - effort_size.y / 2.0),
            effort_galley,
            theme::MUTED,
        );
    }

    response.clicked()
}

/// A stable colour for a project avatar.
fn project_color(name: &str) -> egui::Color32 {
    const COLORS: [egui::Color32; 8] = [
        egui::Color32::from_rgb(217, 119, 87),
        egui::Color32::from_rgb(120, 160, 220),
        egui::Color32::from_rgb(130, 190, 140),
        egui::Color32::from_rgb(200, 170, 90),
        egui::Color32::from_rgb(180, 130, 200),
        egui::Color32::from_rgb(90, 180, 190),
        egui::Color32::from_rgb(220, 140, 140),
        egui::Color32::from_rgb(150, 150, 170),
    ];
    let sum: usize = name.chars().map(|c| c as usize).sum();
    COLORS[sum % COLORS.len()]
}

/// One browser-style tool tab: icon + title + an ✕ to close. Returns the
/// response for the title (to activate) and for the ✕ (to close).
fn tool_tab(
    ui: &mut egui::Ui,
    index: usize,
    icon: icons::Icon,
    title: &str,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::icon(
                    ui,
                    icon,
                    icons::GLYPH,
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::MUTED
                    },
                );
                ui.label(egui::RichText::new(title).size(12.5).color(if selected {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
                icons::icon_button(ui, icons::Icon::Close, 17.0, theme::MUTED)
                    .on_hover_text("Close tab")
            })
            .inner
        });
    let shut = frame.inner;
    // The whole tab body (minus the ✕) switches / drags.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("tool-tab", index)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

/// A big option row on the blank tab's canvas: icon, label and a shortcut.
/// Returns true when clicked.
fn option_row(ui: &mut egui::Ui, icon: icons::Icon, label: &str, shortcut: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click());
    let hovered = response.hovered();
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(10),
        if hovered {
            theme::ELEVATED
        } else {
            theme::PANEL
        },
        egui::Stroke::new(
            1.0_f32,
            if hovered {
                theme::ACCENT
            } else {
                theme::BORDER
            },
        ),
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 18.0, rect.center().y),
        17.0,
        if hovered { theme::ACCENT } else { theme::MUTED },
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 42.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(14.0),
        theme::TEXT,
    );

    let badge_font = egui::FontId::monospace(10.0);
    let badge_width = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(shortcut.to_string(), badge_font.clone(), theme::MUTED)
            .size()
            .x
    });
    let badge = egui::Rect::from_min_size(
        egui::pos2(rect.right() - badge_width - 26.0, rect.center().y - 9.0),
        egui::vec2(badge_width + 12.0, 18.0),
    );
    ui.painter()
        .rect_filled(badge, egui::CornerRadius::same(4), theme::PANEL_ALT);
    ui.painter().text(
        badge.center(),
        egui::Align2::CENTER_CENTER,
        shortcut,
        badge_font,
        theme::MUTED,
    );

    response.clicked()
}

/// A full-width icon + label row on the home surface.
fn home_action(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), theme::PANEL_ALT);
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(7),
            egui::Stroke::new(1.0_f32, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 14.0, rect.center().y),
        15.0,
        if hovered { theme::TEXT } else { theme::MUTED },
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if hovered { theme::TEXT } else { theme::MUTED },
    );
    response.clicked()
}

/// The first letter of a name, uppercased (for the little square badges).
fn first_letter(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

/// A rounded tile holding a single letter, tinted toward `color` — the project
/// and session avatar.
fn letter_badge(painter: &egui::Painter, center: egui::Pos2, letter: &str, color: egui::Color32) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0));
    let tile = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46);
    painter.rect_filled(rect, egui::CornerRadius::same(5), tile);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::proportional(10.5),
        color,
    );
}

/// A small bordered button with an icon and a label (e.g. "New session").
fn ghost_button(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> bool {
    let text = ui
        .painter()
        .layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(12.0),
            theme::TEXT,
        )
        .size()
        .x;
    let width = 26.0 + text + 12.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click());
    let fill = if response.hovered() {
        theme::ELEVATED
    } else {
        theme::PANEL
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(7),
        fill,
        egui::Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 13.0, rect.center().y),
        13.0,
        theme::MUTED,
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 24.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        theme::TEXT,
    );
    response.clicked()
}

/// A Settings nav row: left-aligned label with a filled background when active.
fn settings_nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let hovered = response.hovered();
    let bg = if selected {
        theme::ELEVATED
    } else if hovered {
        theme::PANEL_ALT
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), bg);
    }
    if hovered {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(7),
            egui::Stroke::new(1.0_f32, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        if selected || hovered {
            theme::TEXT
        } else {
            theme::MUTED
        },
    );
    response.clicked()
}

/// Normalize a git remote to its GitHub web URL, if it points at GitHub.
fn github_base(remote: &str) -> Option<String> {
    let trimmed = remote.trim();
    let path = trimmed
        .strip_prefix("git@github.com:")
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))
        .or_else(|| trimmed.strip_prefix("https://github.com/"))
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git://github.com/"))?;
    let path = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .trim_end_matches('/');
    if path.is_empty() {
        None
    } else {
        Some(format!("https://github.com/{path}"))
    }
}

/// Spawn a console tool without showing a console window on Windows.
fn background_command(program: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Open a URL in the user's default browser.
fn open_url(url: &str) {
    let result = {
        #[cfg(windows)]
        {
            // `explorer.exe` is a GUI process, so no console flashes.
            std::process::Command::new("explorer").arg(url).spawn()
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open").arg(url).spawn()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open").arg(url).spawn()
        }
    };
    if let Err(err) = result {
        tracing::warn!(target: "rush", "could not open {url}: {err}");
    }
}

/// Add a scheme to a bare host so `localhost:5173` works from the URL bar.
fn normalize_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw.contains("://") {
        raw.to_string()
    } else if raw.starts_with("localhost")
        || raw.starts_with("127.")
        || raw.starts_with("0.0.0.0")
        || raw.starts_with('[')
    {
        format!("http://{raw}")
    } else {
        format!("https://{raw}")
    }
}

/// Compact path for the terminal header (keep the last two components).
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() <= 2 {
        return path.to_string();
    }
    format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
}

/// The ANSI 16-colour palette, tuned for a dark background.
const ANSI_PALETTE: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 49, 49),
    (13, 188, 121),
    (229, 229, 16),
    (36, 114, 200),
    (188, 63, 188),
    (17, 168, 205),
    (229, 229, 229),
    (102, 102, 102),
    (241, 76, 76),
    (35, 209, 139),
    (245, 245, 67),
    (59, 142, 234),
    (214, 112, 214),
    (41, 184, 219),
    (255, 255, 255),
];

fn indexed_color(index: u8) -> egui::Color32 {
    if (index as usize) < ANSI_PALETTE.len() {
        let (r, g, b) = ANSI_PALETTE[index as usize];
        return egui::Color32::from_rgb(r, g, b);
    }
    if index < 232 {
        let n = index - 16;
        let scale = |value: u8| -> u8 {
            if value == 0 {
                0
            } else {
                55 + value * 40
            }
        };
        return egui::Color32::from_rgb(scale(n / 36), scale((n % 36) / 6), scale(n % 6));
    }
    let grey = 8 + (index - 232) * 10;
    egui::Color32::from_rgb(grey, grey, grey)
}

fn terminal_color(color: ide_terminal::Color, fallback: egui::Color32) -> egui::Color32 {
    match color {
        ide_terminal::Color::Default => fallback,
        ide_terminal::Color::Rgb(r, g, b) => egui::Color32::from_rgb(r, g, b),
        ide_terminal::Color::Indexed(index) => indexed_color(index),
    }
}

fn resolve_terminal_style(style: ide_terminal::Style) -> (egui::Color32, egui::Color32) {
    let mut fg = terminal_color(style.fg, theme::TEXT);
    let bg = terminal_color(style.bg, theme::BG);
    if style.bold {
        if let ide_terminal::Color::Indexed(index) = style.fg {
            if index < 8 {
                fg = indexed_color(index + 8);
            }
        }
    }
    if style.inverse {
        let f = if fg == theme::TEXT { theme::BG } else { fg };
        let b = if bg == theme::BG { theme::TEXT } else { bg };
        return (b, f);
    }
    (fg, bg)
}

/// Map an egui key press to the bytes a shell expects.
fn key_sequence(key: egui::Key, modifiers: egui::Modifiers) -> Option<Vec<u8>> {
    use egui::Key;

    if modifiers.ctrl && !modifiers.alt {
        // Ctrl+V/Ctrl+Shift+V are handled by `Event::Paste`; leave them alone.
        if matches!(key, Key::V | Key::X) {
            return None;
        }
        let control = match key {
            Key::A => 0x01,
            Key::B => 0x02,
            Key::C => 0x03,
            Key::D => 0x04,
            Key::E => 0x05,
            Key::F => 0x06,
            Key::G => 0x07,
            Key::H => 0x08,
            Key::I => 0x09,
            Key::J => 0x0a,
            Key::K => 0x0b,
            Key::L => 0x0c,
            Key::M => 0x0d,
            Key::N => 0x0e,
            Key::O => 0x0f,
            Key::P => 0x10,
            Key::Q => 0x11,
            Key::R => 0x12,
            Key::S => 0x13,
            Key::T => 0x14,
            Key::U => 0x15,
            Key::W => 0x17,
            Key::Y => 0x19,
            Key::Z => 0x1a,
            _ => return None,
        };
        return Some(vec![control]);
    }

    let sequence: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Backspace => b"\x7f",
        Key::Tab if modifiers.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::ArrowUp => b"\x1b[A",
        Key::ArrowDown => b"\x1b[B",
        Key::ArrowRight => b"\x1b[C",
        Key::ArrowLeft => b"\x1b[D",
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::Delete => b"\x1b[3~",
        Key::Insert => b"\x1b[2~",
        _ => return None,
    };
    Some(sequence.to_vec())
}

/// A borderless text button that gains a soft rounded background on hover and
/// stays highlighted while its menu is open — the affordance that lets the
/// composer selectors drop their chevrons.
fn menu_text_button(
    ui: &mut egui::Ui,
    text: &str,
    base: egui::Color32,
    size: f32,
    open: bool,
) -> egui::Response {
    let font = egui::FontId::proportional(size);
    let pad = egui::vec2(8.0, 4.0);
    let measure = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), base);
    let (rect, response) = ui.allocate_exact_size(measure.size() + pad * 2.0, egui::Sense::click());
    let active = response.hovered() || open;
    if active {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(7),
            if open { theme::ELEVATED } else { theme::PANEL },
        );
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        if active { theme::TEXT } else { base },
    );
    response
}

/// One row in the reasoning picker: a check and the level name.
fn effort_row(ui: &mut egui::Ui, effort: Effort, selected: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let fill = if selected {
        theme::ELEVATED
    } else if response.hovered() {
        theme::PANEL_ALT
    } else {
        egui::Color32::TRANSPARENT
    };
    if fill != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), fill);
    }

    if selected {
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 16.0, rect.center().y),
            14.0,
            theme::ACCENT,
            icons::Icon::Check,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        effort.label(),
        egui::FontId::proportional(13.0),
        if selected { theme::TEXT } else { theme::MUTED },
    );

    response.clicked()
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// A representative transcript for visual review (`RUSH_DEMO=1`).
fn demo_transcript() -> Vec<Message> {
    use ide_core::ToolCallId;

    let call = |name: &str, path: &str| ContentBlock::ToolUse {
        id: ToolCallId(format!("call_{name}")),
        name: name.to_string(),
        input: serde_json::json!({ "path": path }),
    };
    let call_edit = |name: &str, path: &str, old: &str, new: &str| ContentBlock::ToolUse {
        id: ToolCallId(format!("call_{name}")),
        name: name.to_string(),
        input: serde_json::json!({ "path": path, "old": old, "new": new }),
    };
    let result = |name: &str, body: &str| Message {
        role: Role::Tool,
        content: vec![ContentBlock::ToolResult {
            id: ToolCallId(format!("call_{name}")),
            content: body.to_string(),
            is_error: false,
        }],
        meta: None,
    };

    vec![
        Message::user("Give the header a brand mark, restyle the tabs, and show tool calls as cards."),
        Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "## Plan\n\n- add a brand mark and mode chip\n- restyle tabs as raised pills\n- render tool calls as collapsible cards\n\n```rust\nlet fill = theme::ELEVATED;\n```".into(),
                },
                call("read_file", "src/theme.rs"),
            ],
            meta: Some(MessageMeta {
                model: Some("claude-sonnet-4-5".into()),
                reasoning: Some(
                    "The header needs a plan. I'll read the theme first, then restyle the tabs."
                        .into(),
                ),
                elapsed_ms: 4_200,
                output_tokens: 182,
            }),
        },
        result("read_file", "pub const ACCENT: Color32 = Color32::from_rgb(94, 234, 212);"),
        Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "Applied the palette and radii.".into(),
                },
                call_edit(
                    "replace_in_file",
                    "src/theme.rs",
                    "PANEL",
                    "ELEVATED",
                ),
            ],
            meta: Some(MessageMeta {
                model: Some("claude-sonnet-4-5".into()),
                reasoning: None,
                elapsed_ms: 2_600,
                output_tokens: 96,
            }),
        },
        result(
            "replace_in_file",
            "replaced 3 occurrence(s) in src/theme.rs",
        ),
        Message::text(
            Role::Assistant,
            "Done. Restyled the theme, tabs, status bar, and the agent panel; approval and mode controls are wired.",
        )
        .with_meta(MessageMeta {
            model: Some("claude-sonnet-4-5".into()),
            reasoning: None,
            elapsed_ms: 3_100,
            output_tokens: 64,
        }),
    ]
}

/// A file tab in the editor strip: the name (with a dirty dot) and an ✕ which
/// sits **right next to it**, like a browser tab. Returns the response for the
/// tab body (to switch) and for the ✕ (to close).
fn file_tab(
    ui: &mut egui::Ui,
    index: usize,
    name: &str,
    dirty: bool,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let title = if dirty {
        format!("{name} ●")
    } else {
        name.to_string()
    };
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(9))
        .inner_margin(egui::Margin {
            left: 11,
            right: 4,
            top: 7,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&title).size(13.5).color(if selected {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
                icons::icon_button(ui, icons::Icon::Close, 15.0, theme::MUTED)
                    .on_hover_text("Close file")
            })
            .inner
        });
    let shut = frame.inner;
    if selected {
        let rect = frame.response.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 7.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 7.0, rect.bottom()),
            ),
            egui::CornerRadius::same(1),
            theme::ACCENT,
        );
    }
    // The whole tab (minus the ✕) switches to it.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("file-tab", index)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

/// A conversation tab in the top strip: icon + title + an ✕ to close. Returns
/// the response for the tab body (to switch) and for the ✕ (to close).
fn chat_tab(
    ui: &mut egui::Ui,
    id: SessionId,
    title: &str,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(9))
        .inner_margin(egui::Margin {
            left: 12,
            right: 6,
            top: 7,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::icon(
                    ui,
                    icons::Icon::Chat,
                    15.0,
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::MUTED
                    },
                );
                ui.label(
                    egui::RichText::new(truncate(title, 24))
                        .size(13.0)
                        .color(if selected { theme::TEXT } else { theme::MUTED }),
                );
                icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                    .on_hover_text("Close chat")
            })
            .inner
        });
    let shut = frame.inner;
    // The whole tab (minus the ✕) switches to it.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("chat-tab", id)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

const IGNORED_DIRS: &[&str] = &[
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
fn is_ignored(name: &str, extra: &[String]) -> bool {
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
fn sample_project_dir() -> Option<PathBuf> {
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

/// Any `RUSH_DEMO*` flag: the visual harness wants deterministic screens, so
/// first-run/onboarding surfaces stay off unless explicitly requested.
fn demo_harness() -> bool {
    // Env vars can't change while the app runs; scan once.
    static DEMO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEMO.get_or_init(|| {
        std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with("RUSH_DEMO"))
    })
}

/// Compact token count for the UI: `200k`, `1M`.
fn format_tokens(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// The labelled rows of the context-budget panel (deterministic order).
fn context_breakdown(estimate: &ide_agent::RequestEstimate) -> [(&'static str, u64); 3] {
    [
        ("System prompt", estimate.system),
        ("Conversation", estimate.conversation),
        ("Tool schemas", estimate.tools),
    ]
}

/// `used` as a whole-number percent of `budget` (0 when the budget is unset),
/// clamped to 0..=100 so the bar never overflows.
fn budget_percent(used: u64, budget: u64) -> u32 {
    used.saturating_mul(100)
        .checked_div(budget)
        .map(|pct| pct.min(100) as u32)
        .unwrap_or(0)
}

/// The context-budget panel body (split out so it can be snapshot-tested).
fn context_body(ui: &mut egui::Ui, estimate: Option<ide_agent::RequestEstimate>, effective: u64) {
    let used = estimate.map(|est| est.total()).unwrap_or(0);
    ui.label(
        egui::RichText::new(format!(
            "{} / {}k effective input · {}%",
            format_tokens(used.min(u32::MAX as u64) as u32),
            effective / 1000,
            budget_percent(used, effective)
        ))
        .color(theme::MUTED)
        .size(11.5),
    );
    ui.add_space(8.0);
    match estimate {
        None => {
            ui.label(
                egui::RichText::new("No request yet — send a message and the split appears here.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        }
        Some(est) => {
            for (label, tokens) in context_breakdown(&est) {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(label)
                            .color(theme::TEXT)
                            .size(12.0)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {}%",
                                tokens,
                                budget_percent(tokens, effective)
                            ))
                            .color(theme::MUTED)
                            .size(11.5),
                        );
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Rough estimate (~4 chars/token). The budget auto-derives from the model's \
                     context window; set a cap in Settings → General.",
                )
                .color(theme::MUTED)
                .size(11.0),
            );
        }
    }
}

/// Order projects most-recently-opened first (Home's Projects rail).
fn sort_recent(projects: &mut [ide_core::project::Project]) {
    projects.sort_by_key(|project| std::cmp::Reverse(project.last_opened_ms));
}

/// Cheap filter so find-in-files does not try to read binaries.
fn is_text_file(path: &Path) -> bool {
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
fn collect_hits(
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

fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Whether to run agent turns in the `rushd` daemon. Defaults on for normal
/// use; `RUSH_DAEMON=0` forces it off and `RUSH_DAEMON=1` forces it on. The
/// visual demo harness (`RUSH_DEMO*`) stays in-process for deterministic shots
/// unless forced on explicitly.
fn daemon_enabled() -> bool {
    match std::env::var("RUSH_DAEMON").ok().as_deref() {
        Some("0") | Some("false") | Some("off") => false,
        Some("1") | Some("true") | Some("on") => true,
        _ => !std::env::vars().any(|(key, _)| key.starts_with("RUSH_DEMO")),
    }
}

/// Spawn a background thread that connects all configured MCP servers and
/// reports the resulting tool adapters back to the UI.
fn spawn_mcp_connect(configs: Vec<McpServerConfig>) -> Receiver<McpResult> {
    let (tx, rx) = std::sync::mpsc::channel::<McpResult>();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| {
                runtime.block_on(ide_agent::connect_with_discovery(
                    &configs,
                    ide_agent::MCP_DISCOVERY_THRESHOLD,
                ))
            })
            .map_err(|err| err.to_string());

        let message = match result {
            Ok(result) => McpResult {
                direct: result.direct,
                discovery: result.discovery,
                errors: result.errors,
            },
            Err(err) => McpResult {
                direct: Vec::new(),
                discovery: None,
                errors: vec![("<runtime>".to_string(), err)],
            },
        };
        let _ = tx.send(message);
    });
    rx
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_tabs_moves_items_and_follows_the_active_index() {
        let mut items = vec!["a", "b", "c", "d"];
        let mut active = Some(2); // c
        reorder_tabs(&mut items, 2, 0, &mut active);
        assert_eq!(items, vec!["c", "a", "b", "d"]);
        assert_eq!(active, Some(0), "active item moved with the tab");

        let mut active = Some(1); // a
        reorder_tabs(&mut items, 3, 1, &mut active);
        assert_eq!(items, vec!["c", "d", "a", "b"]);
        assert_eq!(active, Some(2), "a shifted right by the inserted tab");

        let mut active = Some(0); // c
        reorder_tabs(&mut items, 0, 3, &mut active);
        assert_eq!(items, vec!["d", "a", "b", "c"]);
        assert_eq!(active, Some(3));

        // No-op / out-of-bounds.
        let mut active = Some(1);
        reorder_tabs(&mut items, 9, 0, &mut active);
        reorder_tabs(&mut items, 1, 1, &mut active);
        assert_eq!(items, vec!["d", "a", "b", "c"]);
        assert_eq!(active, Some(1));
    }

    #[test]
    fn text_file_filter_skips_binaries() {
        assert!(is_text_file(Path::new("src/main.rs")));
        assert!(is_text_file(Path::new("Cargo.lock")));
        assert!(!is_text_file(Path::new("logo.png")));
        assert!(!is_text_file(Path::new("rush.exe")));
    }

    #[test]
    fn pretty_keys_formats_binding_specs() {
        assert_eq!(pretty_keys("ctrl+shift+s"), "Ctrl+Shift+S");
        assert_eq!(pretty_keys("ctrl+alt+down"), "Ctrl+Alt+↓");
        assert_eq!(pretty_keys("esc"), "Esc");
        assert_eq!(pretty_keys("ctrl+enter"), "Ctrl+Enter");
        assert_eq!(pretty_keys("f12"), "F12");
        assert_eq!(pretty_keys("ctrl+."), "Ctrl+.");
        assert_eq!(pretty_keys("  ctrl + `  "), "Ctrl+`");
        // Unknown multi-char names are title-cased, not dropped.
        assert_eq!(pretty_keys("ctrl+page_up"), "Ctrl+Page_up");
    }

    #[test]
    fn demo_memory_writes_a_navigable_project_and_app_vault() {
        let base = std::env::temp_dir().join(format!("rush-demo-mem-test-{}", std::process::id()));
        let project = base.join("project");
        let app = base.join("app");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&app).unwrap();

        write_demo_memory(&project, &app);

        let project_vault = ide_agent::memory::Vault::new(&project);
        let app_vault = ide_agent::memory::Vault::new(&app);
        assert!(project_vault.get("build").is_some());
        assert!(project_vault.get("stale-rlibs").is_some());
        assert!(project_vault.get("large-file-mode").is_some());
        assert!(app_vault.get("past-project").is_some());
        // App notes never leak into the project vault.
        assert!(project_vault.get("past-project").is_none());

        // The hub TOC and index were generated.
        let build = project_vault.get("build").unwrap();
        assert!(
            build.body.contains("[[stale-rlibs]]"),
            "hub lists its member: {}",
            build.body
        );
        assert!(!project_vault.index_block().is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn demo_full_project_has_a_real_tree_and_vault() {
        let root = std::env::temp_dir().join(format!("rush-demo-full-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_demo_project(&root);
        write_demo_memory(
            &ide_agent::memory::project_vault_dir(&root),
            &ide_agent::memory::app_vault_dir(&root.join("app")),
        );

        // The files the editor/explorer will show actually exist.
        for rel in ["Cargo.toml", "README.md", "src/agent.rs", "src/tools.rs"] {
            assert!(root.join(rel).is_file(), "missing {rel}");
        }
        let agent = std::fs::read_to_string(root.join("src/agent.rs")).unwrap();
        assert!(agent.contains("pub struct Plan"), "{agent}");

        // The project memory vault is navigable from its index.
        let vault = ide_agent::memory::Vault::new(ide_agent::memory::project_vault_dir(&root));
        assert!(vault.get("build").is_some());
        assert!(!vault.index_block().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_breakdown_and_budget_percent() {
        let estimate = ide_agent::RequestEstimate {
            system: 1_000,
            conversation: 3_000,
            tools: 6_000,
        };
        let rows = context_breakdown(&estimate);
        assert_eq!(
            rows,
            [
                ("System prompt", 1_000),
                ("Conversation", 3_000),
                ("Tool schemas", 6_000),
            ]
        );
        assert_eq!(estimate.total(), 10_000);

        // Percentages are whole numbers, clamped, and 0 when unset.
        assert_eq!(budget_percent(5_000, 10_000), 50);
        assert_eq!(budget_percent(10_000, 10_000), 100);
        assert_eq!(budget_percent(20_000, 10_000), 100);
        assert_eq!(budget_percent(1_000, 0), 0);
    }

    #[test]
    fn context_panel_paints_the_breakdown() {
        let estimate = Some(ide_agent::RequestEstimate {
            system: 1_000,
            conversation: 3_000,
            tools: 6_000,
        });
        let (texts, shapes) = render_once("ctx-test", |ui| context_body(ui, estimate, 12_000));
        assert!(shapes > 0);
        let all = texts.join("\n");
        assert!(all.contains("System prompt"), "{all}");
        assert!(all.contains("Conversation"), "{all}");
        assert!(all.contains("Tool schemas"), "{all}");
        assert!(all.contains("effective input"), "{all}");
    }

    #[test]
    fn context_panel_shows_an_empty_state_before_a_request() {
        let (texts, _) = render_once("ctx-empty", |ui| context_body(ui, None, 48_000));
        let all = texts.join("\n");
        assert!(all.contains("No request yet"), "{all}");
    }

    #[test]
    fn keybinding_conflicts_are_detected() {
        let distinct = [("save", "ctrl+s"), ("close", "Ctrl+W")];
        assert!(keybinding_conflicts(&distinct).is_empty());

        // The same shortcut on two actions is reported once.
        let clash = [
            ("save", "ctrl+s"),
            ("palette", "shift+ctrl+p"),
            ("close", "Ctrl+S"),
        ];
        let conflicts = keybinding_conflicts(&clash);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert!(conflicts[0].contains("save"), "{conflicts:?}");
        assert!(conflicts[0].contains("close"), "{conflicts:?}");
        assert!(!conflicts[0].contains("palette"), "{conflicts:?}");

        // Modifier order is normalised, so these two collide.
        let ordered = [("a", "shift+ctrl+p"), ("b", "ctrl+shift+p")];
        assert_eq!(keybinding_conflicts(&ordered).len(), 1);

        // Blank specs are ignored.
        assert!(keybinding_conflicts(&[("save", ""), ("close", "  ")]).is_empty());
    }

    #[test]
    fn session_markdown_renders_messages() {
        let mut session = ide_core::Session::new(ProjectId::new(), "Test session");
        session.messages = vec![Message::user("hello"), Message::assistant("hi there")];
        let markdown = session_markdown(&session);
        assert!(markdown.starts_with("# Test session"), "{markdown}");
        assert!(markdown.contains("## User"));
        assert!(markdown.contains("## Assistant"));
        assert!(markdown.contains("hi there"));
    }

    #[test]
    fn version_comparison_detects_newer_releases() {
        assert_eq!(parse_version("v1.2.3"), vec![1, 2, 3]);
        assert_eq!(parse_version("1.0.0"), vec![1, 0, 0]);
        assert!(is_newer_version("v1.2.0", "1.1.9"));
        assert!(is_newer_version("v2.0.0", "1.9.9"));
        assert!(!is_newer_version("v1.0.0", "1.0.0"));
        assert!(!is_newer_version("v0.9.0", "1.0.0"));
    }

    #[test]
    fn settings_search_matches_labels_and_keywords() {
        let hits = settings_search("theme");
        assert!(hits
            .iter()
            .any(|(_, section)| *section == SettingsSection::Appearance));
        let hits = settings_search("keybind");
        assert!(hits.iter().any(|(label, _)| label.contains("Keybindings")));
        let hits = settings_search("api key");
        assert!(hits
            .iter()
            .any(|(_, section)| *section == SettingsSection::Extensions));
        assert!(settings_search("zzzz-none").is_empty());
        assert!(settings_search("   ").is_empty());
    }

    #[test]
    fn path_prefix_takes_the_parent_directory() {
        assert_eq!(path_prefix("src/main.rs"), "src");
        assert_eq!(path_prefix("src/a/b.rs"), "src/a");
        // A root-level file is its own prefix (covers that one file).
        assert_eq!(path_prefix("main.rs"), "main.rs");
        // Backslashes normalise to forward slashes.
        assert_eq!(path_prefix("src\\lib.rs"), "src");
    }

    #[test]
    fn parse_imported_config_accepts_json_and_rejects_garbage() {
        let config = parse_imported_config(r#"{ "providers": [] }"#).unwrap();
        assert!(config.providers.is_empty());
        assert!(parse_imported_config("not json").is_err());
    }

    #[test]
    fn sanitize_filename_strips_bad_chars() {
        assert_eq!(sanitize_filename("Hello / World: v2"), "Hello - World- v2");
        assert_eq!(sanitize_filename("..."), "session");
        assert_eq!(sanitize_filename(""), "session");
    }

    #[test]
    fn parses_key_specs() {
        assert!(matches!(
            parse_key_spec("ctrl+shift+p"),
            Some((egui::Key::P, true, true, false))
        ));
        assert!(matches!(
            parse_key_spec("ctrl+`"),
            Some((egui::Key::Backtick, true, false, false))
        ));
        assert!(matches!(
            parse_key_spec("f12"),
            Some((egui::Key::F12, false, false, false))
        ));
        assert!(parse_key_spec("ctrl+nope").is_none());
        assert_eq!(default_binding("save"), "ctrl+s");
        assert_eq!(default_binding("terminal"), "ctrl+`");
    }

    #[test]
    fn find_files_matches_names_and_skips_ignored_dirs() {
        let root = std::env::temp_dir().join(format!(
            "rush-find-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        std::fs::write(root.join("target/main.rs"), "").unwrap();

        let hits = find_files(&root, "main", 10, &[]);
        assert_eq!(hits.len(), 1, "target/ is ignored");
        assert!(hits[0].to_string_lossy().ends_with("main.rs"));

        let hits = find_files(&root, ".rs", 10, &[]);
        assert_eq!(hits.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_ignored_matches_builtin_extras_and_suffixes() {
        // Built-in list (case-insensitive).
        assert!(is_ignored("target", &[]));
        assert!(is_ignored("Target", &[]));
        // Exact extra rule.
        assert!(is_ignored("vendor", &["vendor".into()]));
        assert!(!is_ignored("src", &["vendor".into()]));
        // `*`-prefix rule is a suffix match.
        assert!(is_ignored("debug.log", &["*.log".into()]));
        assert!(is_ignored("swap~", &["*~".into()]));
        assert!(!is_ignored("main.rs", &["*.log".into()]));
        // Blank rules are inert.
        assert!(!is_ignored("src", &["  ".into()]));
    }

    #[test]
    fn find_files_honors_extra_ignore() {
        let root = std::env::temp_dir().join(format!(
            "rush-ignore-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("vendor")).unwrap();
        std::fs::write(root.join("src/app.rs"), "").unwrap();
        std::fs::write(root.join("vendor/app.rs"), "").unwrap();
        std::fs::write(root.join("notes.log"), "").unwrap();

        let hits = find_files(&root, ".rs", 10, &["vendor".into()]);
        assert_eq!(hits.len(), 1, "vendor/ is project-ignored");
        assert!(hits[0].to_string_lossy().contains("src"));

        let hits = find_files(&root, ".", 10, &["*.log".into()]);
        assert!(
            hits.iter()
                .all(|path| !path.to_string_lossy().ends_with(".log")),
            "*.log rule hides the log file"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sort_recent_orders_by_last_opened() {
        use ide_core::project::Project;
        let mut a = Project::new("a", "C:/a");
        let mut b = Project::new("b", "C:/b");
        let mut c = Project::new("c", "C:/c");
        a.last_opened_ms = 100;
        b.last_opened_ms = 300;
        c.last_opened_ms = 200;
        let mut list = vec![a, b, c];
        sort_recent(&mut list);
        let names: Vec<&str> = list.iter().map(|project| project.name.as_str()).collect();
        assert_eq!(names, vec!["b", "c", "a"]);
    }

    #[test]
    fn message_text_content_joins_text_blocks() {
        let message = Message::user("hello world");
        assert!(message.text_content().contains("hello world"));
    }

    #[test]
    fn transcript_fits_a_narrow_column() {
        let chat = demo_transcript();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        for _ in 0..4 {
            let _ = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = ui
                        .allocate_ui_with_layout(
                            egui::vec2(360.0, 700.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                let mut images = std::collections::HashMap::new();
                                let mut open = None;
                                render_chat(ui, &chat, &mut images, &mut open);
                                ui.min_rect()
                            },
                        )
                        .inner;
                });
            });
        }
        assert!(
            rect.width() <= 360.5,
            "transcript overflowed its column: {rect:?}"
        );
        assert!(
            rect.left() >= 7.5,
            "transcript shifted off the left edge: {rect:?}"
        );
    }

    #[test]
    fn transcript_shows_one_footer_per_turn() {
        // Intermediate tool-loop steps must not carry the model/tok-per-second
        // footer; only the turn's final assistant message does.
        let chat = demo_transcript();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut output = ctx.run(input.clone(), |_| {});
        for _ in 0..3 {
            output = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(600.0, 800.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let mut images = std::collections::HashMap::new();
                            let mut open = None;
                            render_chat(ui, &chat, &mut images, &mut open);
                        },
                    );
                });
            });
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            painted_text(&clipped.shape, &mut texts);
        }
        let footers: Vec<&String> = texts.iter().filter(|text| text.contains("tok/s")).collect();
        assert_eq!(
            footers.len(),
            1,
            "expected a single turn footer, got {footers:?}"
        );
        assert!(footers[0].contains("claude-sonnet-4-5"), "{:?}", footers[0]);
    }

    #[test]
    fn mention_at_finds_the_token_under_the_caret() {
        // "@th" typed at the end of a sentence.
        let mention = mention_at("look at @th", 11).expect("a mention");
        assert_eq!((mention.start, mention.end), (8, 11));
        assert_eq!(mention.query, "th");
        // A bare "@" is a mention with an empty query.
        assert_eq!(mention_at("@", 1).unwrap().query, "");
        // A path with slashes stays a single token.
        assert_eq!(mention_at("x @src/a.rs", 11).unwrap().query, "src/a.rs");
        // Not triggered right after a word character.
        assert!(mention_at("mail@x", 6).is_none());
        // Whitespace ends the token before the caret.
        assert!(mention_at("@a b", 4).is_none());
    }

    #[test]
    fn apply_mention_replaces_the_token_and_moves_the_caret() {
        let mention = mention_at("look at @th", 11).unwrap();
        let (text, caret) = apply_mention("look at @th", &mention, "@src/theme.rs");
        assert_eq!(text, "look at @src/theme.rs ");
        assert_eq!(caret, text.chars().count());
    }

    #[test]
    fn diff_change_round_trips_through_apply_text_edits() {
        // The outgoing range (`diff_change`) and the incoming applier
        // (`apply_text_edits`) must agree, including on CRLF and astral chars.
        let pairs = [
            ("", "abc"),
            ("abc", ""),
            ("hello", "hello world"),
            ("a\nb\nc\n", "a\nX\nc\n"),
            ("line1\r\nline2", "line1\r\nchanged"),
            ("café ☕", "cafe"),
            ("a🌍b", "a🌍B"),
            ("🌍🌍", "🌍"),
            ("no change", "no change"),
        ];
        for (old, new) in pairs {
            let Some(change) = diff_change(old, new) else {
                assert_eq!(old, new, "diff_change returned None for a real change");
                continue;
            };
            let edit = ide_lsp::TextEdit {
                range: change.range,
                new_text: change.text.clone(),
            };
            let applied = ide_lsp::apply_text_edits(old, &[edit]);
            assert_eq!(applied, new, "round trip failed for {old:?} -> {new:?}");
        }
    }

    #[test]
    fn tool_file_stats_counts_successful_edits_only() {
        let input = serde_json::json!({ "path": "a.rs", "old": "x", "new": "y\nz" });
        // A tool with no result yet (still running) claims nothing.
        assert_eq!(tool_file_stats("replace_in_file", &input, None), None);
        // A failed edit claims nothing either.
        let err = ("substring not found".to_string(), true);
        assert_eq!(tool_file_stats("replace_in_file", &input, Some(&err)), None);
        // One match: two lines added, one removed.
        let ok = ("replaced 1 occurrence(s) in a.rs".to_string(), false);
        assert_eq!(
            tool_file_stats("replace_in_file", &input, Some(&ok)),
            Some((2, 1))
        );
        // `all` over three matches multiplies the replaced block.
        let many = ("replaced 3 occurrence(s) in a.rs".to_string(), false);
        assert_eq!(
            tool_file_stats("replace_in_file", &input, Some(&many)),
            Some((6, 3))
        );
        // A write adds its lines and removes none.
        let write = serde_json::json!({ "path": "b.rs", "content": "a\nb\nc" });
        let ok = ("wrote 5 bytes to b.rs".to_string(), false);
        assert_eq!(
            tool_file_stats("write_file", &write, Some(&ok)),
            Some((3, 0))
        );
        // Reads carry no line stats.
        let read = serde_json::json!({ "path": "a.rs" });
        let ok = ("contents".to_string(), false);
        assert_eq!(tool_file_stats("read_file", &read, Some(&ok)), None);
    }

    #[test]
    fn reference_label_uses_file_name_and_line() {
        let location = ide_lsp::Location {
            uri: "file:///C:/proj/src/main.rs".into(),
            range: ide_lsp::Range {
                start: ide_lsp::Position {
                    line: 4,
                    character: 2,
                },
                end: ide_lsp::Position {
                    line: 4,
                    character: 5,
                },
            },
        };
        let label = reference_label(&location);
        assert!(label.contains("main.rs"), "{label}");
        assert!(label.contains("5:3"), "{label}");
    }

    #[test]
    fn compose_user_message_wraps_attachments() {
        let attachment = Attachment {
            label: "a.rs".into(),
            text: "fn a() {}".into(),
            image: None,
        };
        let out = compose_user_message("explain this", std::slice::from_ref(&attachment));
        assert!(out.contains("explain this"));
        assert!(out.contains("<attachment name=\"a.rs\">"));
        assert!(out.contains("fn a() {}"));
        // An attachment-only message still carries content.
        let only = compose_user_message("", std::slice::from_ref(&attachment));
        assert!(only.starts_with("<attachment"));
        // No attachments returns the text unchanged.
        assert_eq!(compose_user_message("hi", &[]), "hi");
    }

    #[test]
    fn image_attachments_are_not_folded_into_text() {
        let image = Attachment {
            label: "pasted".into(),
            text: String::new(),
            image: Some(ImageAttachment {
                label: "pasted".into(),
                media_type: "image/png".into(),
                data: "AAAA".into(),
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                texture: None,
            }),
        };
        assert_eq!(
            compose_user_message("look", std::slice::from_ref(&image)),
            "look"
        );
        assert_eq!(compose_user_message("", &[image]), "");
    }

    #[test]
    fn png_round_trip_encodes_and_decodes() {
        let rgba = vec![255u8, 0, 0, 255, 0, 255, 0, 255];
        let data = encode_png_base64(2, 1, &rgba).expect("encode");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .expect("base64");
        let (width, height, decoded) = decode_image_rgba(&bytes).expect("decode");
        assert_eq!((width, height), (2, 1));
        assert_eq!(decoded, rgba);
    }

    #[test]
    fn find_matches_is_case_insensitive_and_non_overlapping() {
        let text = "let Foo = foo(); // FOO";
        let matches = find_matches(text, "foo", false);
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0], (4, 7)); // Foo
        assert_eq!(matches[1], (10, 13)); // foo
        assert_eq!(matches[2], (20, 23)); // FOO
        assert!(find_matches(text, "foo", true).len() == 1);
        assert!(find_matches(text, "", false).is_empty());
    }

    #[test]
    fn find_matches_uses_char_indices_for_unicode() {
        // `é` is one char but two bytes; ranges must stay in char space.
        let text = "é é";
        let matches = find_matches(text, "é", false);
        assert_eq!(matches, vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn textbuffer_replace_handles_unicode() {
        let mut text = ide_editor::TextBuffer::from_str("aébc");
        text.replace(1, 2, "X"); // replace the é
        assert_eq!(text.text(), "aXbc");
        text.replace(0, 3, "hi");
        assert_eq!(text.text(), "hic");
    }

    #[test]
    fn diff_change_is_a_single_range() {
        let change = diff_change("hello world", "hello brave world").unwrap();
        assert_eq!(
            change.range.start,
            ide_lsp::Position {
                line: 0,
                character: 6
            }
        );
        assert_eq!(
            change.range.end,
            ide_lsp::Position {
                line: 0,
                character: 6
            }
        );
        assert_eq!(change.text, "brave ");

        let change = diff_change("a\nb\nc", "a\nB\nc").unwrap();
        assert_eq!(
            change.range.start,
            ide_lsp::Position {
                line: 1,
                character: 0
            }
        );
        assert_eq!(
            change.range.end,
            ide_lsp::Position {
                line: 1,
                character: 1
            }
        );
        assert_eq!(change.text, "B");

        assert!(diff_change("same", "same").is_none());
    }

    #[test]
    fn position_in_counts_utf16_units() {
        let text = "aé\n😀b";
        assert_eq!(
            position_in(text, 0),
            ide_lsp::Position {
                line: 0,
                character: 0
            }
        );
        assert_eq!(
            position_in(text, 2),
            ide_lsp::Position {
                line: 0,
                character: 2
            }
        );
        assert_eq!(
            position_in(text, 3),
            ide_lsp::Position {
                line: 1,
                character: 0
            }
        );
        assert_eq!(
            position_in(text, 4),
            ide_lsp::Position {
                line: 1,
                character: 2
            }
        );
    }

    #[test]
    fn collect_hits_finds_lines_and_skips_ignored_dirs() {
        let root = std::env::temp_dir().join(format!("rush-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("src/a.rs"), "alpha\nBeta\nbeta\n").unwrap();
        std::fs::write(root.join("target/skip.rs"), "beta\n").unwrap();

        let hits = collect_hits(&root, "beta", false, 100, &[]);
        assert_eq!(hits.len(), 2, "case-insensitive match in src only");
        assert_eq!(hits[0].line, 2);
        assert!(hits
            .iter()
            .all(|hit| !hit.path.to_string_lossy().contains("target")));

        let exact = collect_hits(&root, "Beta", true, 100, &[]);
        assert_eq!(exact.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Recursively collect every text run painted in a frame (via `Shape::Text`
    /// galleys). This is the backbone of the headless UI snapshot tests.
    fn painted_text(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    painted_text(shape, out);
                }
            }
            _ => {}
        }
    }

    fn render_once(id: &str, mut add: impl FnMut(&mut egui::Ui)) -> (Vec<String>, usize) {
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        let mut shape_count = 0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        // A few passes: egui initialises areas on the first pass and paints
        // their content on later ones, so snapshot the last frame.
        let mut output = ctx.run(input.clone(), |_ctx| {});
        for _ in 0..3 {
            output = ctx.run(input.clone(), |ctx| {
                modal_at(ctx, id, "Snapshot", 400.0, 0.0, &mut add);
            });
        }
        for clipped in &output.shapes {
            shape_count += 1;
            painted_text(&clipped.shape, &mut texts);
        }
        (texts, shape_count)
    }

    #[test]
    fn modal_ignores_backdrop_clicks_and_closes_on_escape() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let close = std::cell::Cell::new(false);
        let draw = |ctx: &egui::Context| {
            let result = modal_at(ctx, "backdrop-test", "Dialog", 400.0, 0.0, |ui| {
                ui.label("body");
            });
            if result {
                close.set(true);
            }
        };
        // Warm up so the modal area exists.
        for _ in 0..3 {
            let _ = ctx.run(input.clone(), |ctx| draw(ctx));
        }

        // A click far from the centred dialog (top-left of the window) must not
        // dismiss it.
        let pos = egui::pos2(20.0, 20.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        input.events = vec![egui::Event::PointerMoved(pos), button(pos, true)];
        let _ = ctx.run(input.clone(), |ctx| draw(ctx));
        input.events = vec![button(pos, false)];
        let _ = ctx.run(input.clone(), |ctx| draw(ctx));
        assert!(!close.get(), "a backdrop click must not dismiss a dialog");

        // Dragging the backdrop (which covers the borderless title bar) starts a
        // window drag instead.
        input.events = vec![egui::Event::PointerMoved(pos), button(pos, true)];
        let _ = ctx.run(input.clone(), |ctx| draw(ctx));
        input.events = vec![egui::Event::PointerMoved(pos + egui::vec2(40.0, 30.0))];
        let output = ctx.run(input.clone(), |ctx| draw(ctx));
        let dragging = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|viewport| {
                viewport
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::ViewportCommand::StartDrag))
            })
            .unwrap_or(false);
        assert!(dragging, "dragging the backdrop must start a window drag");
        input.events = vec![button(pos + egui::vec2(40.0, 30.0), false)];
        let _ = ctx.run(input.clone(), |ctx| draw(ctx));
        assert!(
            !close.get(),
            "dragging the backdrop must not dismiss a dialog"
        );

        // Escape still dismisses it (keyboard users are not trapped).
        input.events = vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let _ = ctx.run(input, |ctx| draw(ctx));
        assert!(close.get(), "Escape must dismiss the dialog");
    }

    #[test]
    fn parses_openrouter_model_metadata() {
        let json = serde_json::json!({
            "data": [{
                "id": "anthropic/claude-sonnet-4.5",
                "context_length": 200000,
                "top_provider": { "max_completion_tokens": 64000 },
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["text"]
                },
                "supported_parameters": ["tools", "reasoning"]
            }]
        });
        let entries = parse_openrouter_models(&json);
        let (_, meta) = entries
            .iter()
            .find(|(key, _)| key.starts_with("openrouter/"))
            .expect("entry");
        assert_eq!(meta.context_tokens, Some(200_000));
        assert_eq!(meta.max_output_tokens, Some(64_000));
        assert_eq!(meta.input, vec!["text", "image"]);
        assert_eq!(meta.output, vec!["text"]);
        assert!(meta.tools && meta.reasoning);
        assert!(entries.iter().any(|(key, _)| key == "model/claudesonnet45"));
    }

    #[test]
    fn pager_paints_dots_without_labels() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run(input.clone(), |_| {});
        for _ in 0..3 {
            output = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(760.0);
                    setup_pager(ui, 0);
                });
            });
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            painted_text(&clipped.shape, &mut texts);
        }
        assert!(
            texts.is_empty(),
            "pager dots must not paint labels: {texts:?}"
        );
        assert!(output.shapes.len() >= 3, "expected three dots");
    }

    #[test]
    fn onboarding_illustrations_paint_shapes() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        for step in 0..3 {
            let mut output = ctx.run(input.clone(), |_| {});
            for _ in 0..2 {
                output = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.add_space(20.0);
                        setup_illustration(ui, step, 600.0);
                    });
                });
            }
            assert!(
                output.shapes.len() > 12,
                "illustration {step} painted only {} shapes",
                output.shapes.len()
            );
        }
    }

    #[test]
    fn headless_modal_paints_its_content() {
        let (texts, shapes) = render_once("snap-content", |ui| {
            ui.label("hello snapshot");
            ui.label("second line");
        });
        assert!(shapes > 0, "a modal must paint shapes");
        let joined = texts.join("\n");
        assert!(joined.contains("Snapshot"), "title missing: {joined}");
        assert!(joined.contains("hello snapshot"), "body missing: {joined}");
        assert!(joined.contains("second line"), "body missing: {joined}");
    }

    #[test]
    fn headless_render_is_deterministic() {
        let (first, shapes_a) = render_once("snap-determinism", |ui| {
            ui.label("deterministic");
        });
        let (second, shapes_b) = render_once("snap-determinism", |ui| {
            ui.label("deterministic");
        });
        assert_eq!(shapes_a, shapes_b, "shape count must be stable");
        assert_eq!(first, second, "painted text must be stable");
    }

    /// Icons paint without panicking and contribute nothing to the text layer
    /// (they are vector textures, not glyphs) — guarding the "no icon font"
    /// invariant.
    #[test]
    fn headless_icons_paint_as_shapes_not_text() {
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for icon in [
                    icons::Icon::Home,
                    icons::Icon::Close,
                    icons::Icon::Folder,
                    icons::Icon::Gear,
                ] {
                    icons::icon(ui, icon, 16.0, theme::MUTED);
                }
            });
        });
        let mut shapes = 0;
        for clipped in &output.shapes {
            shapes += 1;
            painted_text(&clipped.shape, &mut texts);
        }
        assert!(shapes > 0, "icons must paint shapes");
        assert!(
            texts.iter().all(|text| !text.contains('\u{fffd}')),
            "icons must not produce missing-glyph boxes"
        );
    }

    /// Render three buttons in a frame with the given events; return their ids.
    fn render_buttons(
        ctx: &egui::Context,
        base: &egui::RawInput,
        events: Vec<egui::Event>,
    ) -> Vec<egui::Id> {
        let mut raw = base.clone();
        raw.events = events;
        let mut ids = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for label in ["alpha", "beta", "gamma"] {
                    ids.push(ui.button(label).id);
                }
            });
        });
        ids
    }

    fn key_event(shift: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                shift,
                ..Default::default()
            },
        }
    }

    /// Keyboard-only run-through: Tab and Shift+Tab move focus across controls
    /// in order, with no pointer input at all.
    #[test]
    fn keyboard_tab_cycles_focus_across_controls() {
        let ctx = egui::Context::default();
        let base = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let _ = render_buttons(&ctx, &base, vec![]);
        // Tab walks forward through the three controls...
        let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
        let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
        let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[2]));
        // ...and Shift+Tab walks back to the previous control (applied on the
        // following frame, per egui's focus model).
        let _ = render_buttons(&ctx, &base, vec![key_event(true)]);
        let ids = render_buttons(&ctx, &base, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
    }

    /// Icon buttons are keyboard-focusable (Tab can reach them), so an
    /// icon-only control is operable without a pointer.
    #[test]
    fn icon_buttons_are_keyboard_focusable() {
        let ctx = egui::Context::default();
        let base = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        fn render_icons(
            ctx: &egui::Context,
            base: &egui::RawInput,
            events: Vec<egui::Event>,
        ) -> Vec<egui::Id> {
            let mut raw = base.clone();
            raw.events = events;
            let mut ids = Vec::new();
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for icon in [icons::Icon::Home, icons::Icon::Gear] {
                        ids.push(icons::icon_button(ui, icon, 24.0, theme::MUTED).id);
                    }
                });
            });
            ids
        }
        let _ = render_icons(&ctx, &base, vec![]);
        let ids = render_icons(&ctx, &base, vec![key_event(false)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
        let ids = render_icons(&ctx, &base, vec![key_event(false)]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
    }

    fn escape_event() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// A keyboard-only walkthrough must not trap focus: Escape always releases
    /// it, and Tab reaches text inputs as well as buttons.
    #[test]
    fn escape_releases_focus_and_tab_reaches_inputs() {
        let ctx = egui::Context::default();
        let base = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut text = String::new();
        fn render(
            ctx: &egui::Context,
            base: &egui::RawInput,
            events: Vec<egui::Event>,
            text: &mut String,
        ) -> Vec<egui::Id> {
            let mut raw = base.clone();
            raw.events = events;
            let mut ids = Vec::new();
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ids.push(ui.button("first").id);
                    ids.push(ui.add(egui::TextEdit::singleline(text)).id);
                });
            });
            ids
        }
        let _ = render(&ctx, &base, vec![], &mut text);
        // Tab reaches the button, then the text input.
        let ids = render(&ctx, &base, vec![key_event(false)], &mut text);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
        let ids = render(&ctx, &base, vec![key_event(false)], &mut text);
        assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
        // Escape releases focus — no trap.
        let _ = render(&ctx, &base, vec![escape_event()], &mut text);
        assert_eq!(ctx.memory(|m| m.focused()), None);
    }

    /// The universal focus ring paints only when a control is focused (and never
    /// panics otherwise), so a keyboard user can always see where focus is.
    #[test]
    fn focus_ring_paints_only_when_something_is_focused() {
        let base = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            ..Default::default()
        };
        fn shape_count(ctx: &egui::Context, base: &egui::RawInput, request: bool) -> usize {
            let out = ctx.run(base.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.button("focusable");
                    if request {
                        response.request_focus();
                    }
                    paint_focus_ring(ctx, &[]);
                });
            });
            out.shapes.len()
        }
        let unfocused = shape_count(&egui::Context::default(), &base, false);
        let focused = shape_count(&egui::Context::default(), &base, true);
        assert!(
            focused > unfocused,
            "focused control must add a focus ring ({focused} vs {unfocused})"
        );
    }

    #[test]
    fn github_remotes_normalize_to_web_urls() {
        assert_eq!(
            github_base("https://github.com/acme/demo.git").as_deref(),
            Some("https://github.com/acme/demo")
        );
        assert_eq!(
            github_base("git@github.com:acme/demo.git").as_deref(),
            Some("https://github.com/acme/demo")
        );
        assert_eq!(
            github_base("ssh://git@github.com/acme/demo").as_deref(),
            Some("https://github.com/acme/demo")
        );
        assert_eq!(github_base("https://gitlab.com/acme/demo"), None);
    }

    #[test]
    fn browser_urls_get_a_scheme() {
        assert_eq!(normalize_url("localhost:5173"), "http://localhost:5173");
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(normalize_url("http://a.test/x"), "http://a.test/x");
        assert_eq!(normalize_url("  "), "");
    }
}
