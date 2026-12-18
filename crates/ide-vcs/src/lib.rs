//! Thin, dependency-free Git integration on top of the `git` CLI.
//!
//! Shelling out keeps the binary small and matches what the user sees in a
//! terminal. All functions are synchronous and take a workspace root.

use std::path::Path;
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("git error: {0}")]
    Git(String),
}

pub type Result<T> = std::result::Result<T, GitError>;

/// A `git` command for `root`. On Windows it is spawned with
/// `CREATE_NO_WINDOW`: `rush.exe` is a GUI-subsystem process with no console,
/// so a bare `git` spawn would flash a cmd window over the app on every status
/// refresh.
fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn run(root: &Path, args: &[&str]) -> Result<String> {
    let output = git_command(root, args).output()?;

    if !output.status.success() {
        return Err(GitError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn is_repo(root: &Path) -> bool {
    git_command(root, &["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct GitFile {
    /// Path relative to the repository root.
    pub path: String,
    /// Index (staged) status code, e.g. `M`, `A`, `?`.
    pub index: char,
    /// Worktree (unstaged) status code.
    pub worktree: char,
}

impl GitFile {
    pub fn is_untracked(&self) -> bool {
        self.index == '?' && self.worktree == '?'
    }

    pub fn is_staged(&self) -> bool {
        self.index != ' ' && self.index != '?'
    }
}

#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    pub branch: Option<String>,
    pub files: Vec<GitFile>,
}

impl GitStatus {
    pub fn is_clean(&self) -> bool {
        self.files.is_empty()
    }
}

pub fn status(root: &Path) -> Result<GitStatus> {
    let text = run(root, &["status", "--porcelain=v1", "-b"])?;
    let mut status = GitStatus::default();

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let branch = rest
                .split("...")
                .next()
                .unwrap_or(rest)
                .split(' ')
                .next()
                .unwrap_or(rest);
            if !branch.is_empty() && branch != "HEAD" {
                status.branch = Some(branch.to_string());
            }
            continue;
        }

        if line.len() < 4 {
            continue;
        }

        let index = line.as_bytes()[0] as char;
        let worktree = line.as_bytes()[1] as char;
        let raw_path = &line[3..];
        let path = raw_path
            .split(" -> ")
            .last()
            .unwrap_or(raw_path)
            .to_string();

        status.files.push(GitFile {
            path,
            index,
            worktree,
        });
    }

    Ok(status)
}

/// Unstaged diff for a file (untracked files return an empty string).
pub fn diff(root: &Path, path: &str) -> Result<String> {
    run(root, &["diff", "--", path])
}

/// Staged diff for a file.
pub fn diff_staged(root: &Path, path: &str) -> Result<String> {
    run(root, &["diff", "--cached", "--", path])
}

pub fn stage(root: &Path, path: &str) -> Result<()> {
    run(root, &["add", "--", path]).map(|_| ())
}

pub fn unstage(root: &Path, path: &str) -> Result<()> {
    // `restore --staged` handles the normal case; `rm --cached` handles a repo
    // that has no commits yet.
    match run(root, &["restore", "--staged", "--", path]) {
        Ok(_) => Ok(()),
        Err(_) => run(root, &["rm", "--cached", "--", path]).map(|_| ()),
    }
}

pub fn commit(root: &Path, message: &str) -> Result<String> {
    run(root, &["commit", "-m", message])
}

/// The `origin` remote URL, if the repo has one.
pub fn remote_url(root: &Path) -> Result<Option<String>> {
    match run(root, &["remote", "get-url", "origin"]) {
        Ok(text) => {
            let text = text.trim().to_string();
            Ok((!text.is_empty()).then_some(text))
        }
        Err(_) => Ok(None),
    }
}

#[derive(Debug, Clone)]
pub struct GitCommit {
    pub short_hash: String,
    pub author: String,
    pub subject: String,
}

pub fn log(root: &Path, limit: usize) -> Result<Vec<GitCommit>> {
    let count = limit.max(1).to_string();
    let format = "--pretty=format:%h%x09%an%x09%s";
    let arg = format!("-n{count}");
    let text = run(root, &["log", format, &arg])?;

    Ok(text
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            Some(GitCommit {
                short_hash: parts.next()?.to_string(),
                author: parts.next()?.to_string(),
                subject: parts.next()?.to_string(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("rush-git-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        root
    }

    #[test]
    fn status_stage_commit_round_trip() {
        let root = init_repo("roundtrip");
        std::fs::write(root.join("a.txt"), "hello").unwrap();

        assert!(is_repo(&root));
        let st = status(&root).unwrap();
        assert_eq!(st.files.len(), 1);
        assert!(st.files[0].is_untracked());

        stage(&root, "a.txt").unwrap();
        let staged = status(&root).unwrap();
        assert!(staged.files[0].is_staged());

        commit(&root, "initial").unwrap();
        assert!(status(&root).unwrap().is_clean());

        let log = log(&root, 5).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].subject, "initial");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_branch_name() {
        let root = init_repo("branch");
        std::fs::write(root.join("a.txt"), "x").unwrap();
        stage(&root, "a.txt").unwrap();
        commit(&root, "initial").unwrap();

        let status = status(&root).unwrap();
        assert!(status.branch.is_some());
    }

    #[test]
    fn reads_the_origin_remote() {
        let root = init_repo("remote");
        assert_eq!(remote_url(&root).unwrap(), None);

        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .expect("run git");
            assert!(output.status.success());
        };
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/demo.git",
        ]);
        assert_eq!(
            remote_url(&root).unwrap().as_deref(),
            Some("https://github.com/acme/demo.git")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
