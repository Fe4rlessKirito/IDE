//! App construction and daemon wiring: startup, `connect_or_spawn_daemon`, config save, project open/choose dialogs, and the project picker.

use super::settings::spawn_mcp_connect;
use super::update::round_window_corners;
use super::widgets::background_command;
use super::*;

impl RushApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let t0 = std::time::Instant::now();
        theme::apply(&cc.egui_ctx);
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "startup: theme");
        round_window_corners(cc);
        let window_hwnd = {
            #[cfg(windows)]
            {
                use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
                cc.window_handle()
                    .ok()
                    .and_then(|handle| match handle.as_raw() {
                        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
                        _ => None,
                    })
            }
            #[cfg(not(windows))]
            {
                None
            }
        };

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
            editor_focus_id: None,
            editor_states: HashMap::new(),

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
            tool_pill_top: 0.0,
            tool_strip_height: 0.0,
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
            preview_zoom: 1.0,
            preview_pan: egui::Vec2::ZERO,
            transcript_images: HashMap::new(),
            last_backup: HashMap::new(),
            pending_restore: crate::backup::scan(),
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
            browser_started: false,
            browser: None,
            browser_nav_rx: None,
            window_hwnd,
            show_extras: true,
            terminal_scroll: 0,
            plan: Vec::new(),
            plan_open: false,
            memory_view: crate::memory_view::MemoryPanel::default(),
            memory_demo_dirs: None,
            memory_layout_key: None,
            panel_anim: 1.0,
            panel_resize_active: false,
            chat_resize_active: false,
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
            let file = root.join("crates/ide-gui/src/app/mod.rs");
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
            let url =
                std::env::var("RUSH_BROWSER_URL").unwrap_or_else(|_| BROWSER_HOME.to_string());
            app.browser_navigate(&url);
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
            let file = root.join("crates/ide-gui/src/theme.rs");
            if file.is_file() {
                app.open_file(file);
            }
            app.input = "Summarize the attached file.".into();
            app.attach_active_file();
        }
        if std::env::var_os("RUSH_DEMO_READER").is_some() {
            let root = std::env::current_dir().unwrap_or_default();
            app.project_path = root.display().to_string();
            app.open_project();
            let file = root.join("docs/ARCHITECTURE.md");
            if file.is_file() {
                app.open_reader_tab(file);
            }
        }
        if std::env::var_os("RUSH_DEMO_EDITDIFF").is_some() {
            let root = std::env::current_dir().unwrap_or_default();
            app.project_path = root.display().to_string();
            app.open_project();
            let file = root.join("crates/ide-gui/src/app/transcript.rs");
            let before =
                "fn tool_row() {\n    let stats = tool_file_stats();\n    show_row();\n}\n";
            let after = "fn tool_row() {\n    let stats = tool_file_stats();\n    let edit = tool_edit_change();\n    show_row();\n}\n";
            app.open_edit_diff_tab(file, before.into(), after.into());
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
                path: None,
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
    pub(super) fn connect_or_spawn_daemon(&self) -> Option<ide_server::proto::CoreClient> {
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
        // `rushd` is a background service: never pop a console window.
        let mut command = background_command(&exe);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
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
    pub(super) fn restart_daemon(&mut self) {
        if !self.daemon {
            return;
        }
        self.daemon_client = None;
        #[cfg(windows)]
        let _ = background_command("taskkill")
            .args(["/IM", "rushd.exe", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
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
    pub(super) fn save_config(&mut self) {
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

    pub(super) fn active_project_path(&self) -> PathBuf {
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
    pub(super) fn new_project(&mut self) {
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
    }

    /// Open a native folder picker and switch the project to the chosen folder.
    pub(super) fn choose_project_folder(&mut self) {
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
    }

    /// Poll the folder picker; a new project asks for a name, while opening a
    /// project switches to the chosen folder directly.
    pub(super) fn poll_folder_picker(&mut self) {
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

    pub(super) fn open_project(&mut self) {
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
    pub(super) fn open_project_at(&mut self, mut path: PathBuf, exact: bool) {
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
    }
}

/// Whether to run agent turns in the `rushd` daemon. Defaults on for normal
/// use; `RUSH_DAEMON=0` forces it off and `RUSH_DAEMON=1` forces it on. The
/// visual demo harness (`RUSH_DEMO*`) stays in-process for deterministic shots
/// unless forced on explicitly.
pub(super) fn daemon_enabled() -> bool {
    match std::env::var("RUSH_DAEMON").ok().as_deref() {
        Some("0") | Some("false") | Some("off") => false,
        Some("1") | Some("true") | Some("on") => true,
        _ => !std::env::vars().any(|(key, _)| key.starts_with("RUSH_DEMO")),
    }
}
