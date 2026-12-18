//! Chat sessions: switching/resuming, open-chat tabs, workspace snapshots and session/config export/import.

use super::*;

impl RushApp {
    /// Write the current session to a file the user picks (Markdown or JSON).
    pub(super) fn export_session(&mut self, markdown: bool) {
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
    pub(super) fn current_session_for_export(&mut self) -> Option<ide_core::Session> {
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
    pub(super) fn export_config(&mut self) {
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
    pub(super) fn import_config(&mut self) {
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

    /// Capture the current tools-side state for the active chat.
    pub(super) fn snapshot_workspace(&self) -> ChatWorkspace {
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

    pub(super) fn adopt_workspace(&mut self, workspace: ChatWorkspace) {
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

    /// Make sure `id` has a tab in the top bar.
    pub(super) fn ensure_open_chat(&mut self, id: SessionId) {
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
    pub(super) fn close_chat(&mut self, id: SessionId) {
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
    pub(super) fn switch_to_session(&mut self, id: SessionId) {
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

    pub(super) fn resume_session(&mut self, session: ide_core::Session) {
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

    pub(super) fn new_session_from_home(&mut self) {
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
}
