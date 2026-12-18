//! Git status refresh (background), GitHub consent/login, stage/unstage/commit and the git window.

use super::*;

impl RushApp {
    pub(super) fn refresh_git(&mut self) {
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
    pub(super) fn poll_git(&mut self) {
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

    pub(super) fn github_consent(&self) -> bool {
        self.core.config().ui.github_consent
    }

    /// Record the user's permission to use their `gh` login / git credentials.
    pub(super) fn set_github_consent(&mut self, allowed: bool) {
        let ui = &mut self.core.config_mut().ui;
        ui.github_consent = allowed;
        ui.github_consent_denied = !allowed;
        self.github_login = None;
        self.github_checked = false;
        self.github_check_rx = None;
        self.save_config();
    }

    /// Ask `gh` who is signed in, off the UI thread. Only runs with consent.
    pub(super) fn ensure_github_login(&mut self) {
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

    pub(super) fn poll_github_login(&mut self) {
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
    pub(super) fn open_github(&self, url: &str) {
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

    pub(super) fn select_git_file(&mut self, path: &str) {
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

    pub(super) fn stage_selected(&mut self) {
        if let Some(path) = self.git_selected.clone() {
            let root = self.active_project_path();
            if let Err(err) = ide_vcs::stage(&root, &path) {
                self.report_error(format!("stage failed: {err}"));
            }
            self.refresh_git();
        }
    }

    pub(super) fn unstage_selected(&mut self) {
        if let Some(path) = self.git_selected.clone() {
            let root = self.active_project_path();
            if let Err(err) = ide_vcs::unstage(&root, &path) {
                self.report_error(format!("unstage failed: {err}"));
            }
            self.refresh_git();
        }
    }

    pub(super) fn commit_git(&mut self) {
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

    pub(super) fn git_window(&mut self, ctx: &egui::Context) {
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
}
