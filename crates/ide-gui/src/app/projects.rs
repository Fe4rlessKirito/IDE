//! Project/session metadata loading (background SQLite), project selection, session creation/persistence and project settings.

use super::*;

impl RushApp {
    pub(super) fn resume_newest_session(&mut self, project_id: ProjectId) {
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
    pub(super) fn project_sessions(&mut self, project: ProjectId) -> Vec<ide_core::Session> {
        self.core.sessions(project).to_vec()
    }

    /// Find a session in any project's in-memory cache. Open chat tabs are
    /// global, so the strip must be able to show sessions from projects other
    /// than the active one.
    pub(super) fn find_session_in_cache(&self, id: SessionId) -> Option<ide_core::Session> {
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
    pub(super) fn load_full_session(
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
    pub(super) fn refresh_sessions(&mut self, project: ProjectId) {
        if let Some(client) = self.daemon_client.as_mut() {
            if let Ok(sessions) = self.rt.block_on(client.sessions(project)) {
                self.core.set_sessions(project, sessions);
                return;
            }
        }
        self.core.load_sessions(project);
    }

    /// Create and persist a session (through the daemon when enabled).
    pub(super) fn new_session(
        &mut self,
        project: ProjectId,
        title: &str,
    ) -> Option<ide_core::Session> {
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
    pub(super) fn persist_messages(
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

    /// Add an extra workspace root to the active project (multi-root), persisted
    /// in `.rush/settings.json`.
    pub(super) fn add_workspace_folder(&mut self) {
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
    pub(super) fn open_sample_project(&mut self) {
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
    pub(super) fn ignore_active(&mut self, folder: bool) {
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

    pub(super) fn select_project(&mut self, id: ProjectId) {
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
    pub(super) fn start_project_load(&mut self, id: ProjectId) {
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
    pub(super) fn poll_project_load(&mut self) {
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
}
