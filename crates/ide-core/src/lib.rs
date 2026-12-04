//! Core domain types shared by every crate in the workspace.
//!
//! This crate intentionally has no async runtime, no HTTP and no UI. It is the
//! vocabulary that the provider, agent, MCP, skills, editor and frontends all
//! speak. Keeping it dependency-light is what lets the same core drive a GUI, a
//! TUI and a future daemon.

pub mod config;
pub mod diff;
pub mod error;
pub mod ids;
pub mod message;
pub mod project;
pub mod session;

pub use config::Config;
pub use diff::{apply, diff_hunks, render_hunk, DiffLine, Hunk};
pub use error::{CoreError, Result};
pub use ids::{AccountId, ProjectId, SessionId, ToolCallId};
pub use message::{ContentBlock, Message, Role};
pub use project::Project;
pub use session::Session;
