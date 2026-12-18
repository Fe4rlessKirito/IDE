//! Rush demo harness (`RUSH_DEMO_FULL`/`RUSH_DEMO_HOME`/…): writes throwaway temp projects, transcripts and memory; never touches the repo.

use super::*;

impl RushApp {
    /// `RUSH_DEMO_FULL`: fill every surface from one flag — a real temp project on
    /// disk, Home projects + sessions, a rich transcript, a project memory vault,
    /// an open file, a seeded review, and the tools panel open on Review. Writes
    /// only to temp/config dirs, never the repo.
    pub(super) fn seed_demo_full(&mut self) {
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
    pub(super) fn seed_demo_memory(&mut self) {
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
    pub(super) fn seed_demo_review(&mut self) {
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
}

/// Write the sample vault used by `RUSH_DEMO_MEMORY` into `project` and `app`.
/// Kept pure (no temp-dir setup) so it can be tested directly.
pub(super) fn write_demo_memory(project: &Path, app: &Path) {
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
pub(super) fn write_demo_project(root: &Path) {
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

/// A representative transcript for visual review (`RUSH_DEMO=1`).
pub(super) fn demo_transcript() -> Vec<Message> {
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

/// Any `RUSH_DEMO*` flag: the visual harness wants deterministic screens, so
/// first-run/onboarding surfaces stay off unless explicitly requested.
pub(super) fn demo_harness() -> bool {
    // Env vars can't change while the app runs; scan once.
    static DEMO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEMO.get_or_init(|| {
        std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with("RUSH_DEMO"))
    })
}
