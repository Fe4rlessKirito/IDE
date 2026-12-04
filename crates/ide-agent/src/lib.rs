//! Agent loop and built-in tools.
//!
//! The agent owns the think -> call tool -> observe loop. It does not know about
//! the GUI: it emits `AgentEvent`s and mutates a message history.

pub mod agent;
pub mod changes;
pub mod mcp;
pub mod tools;

pub use agent::{Agent, AgentError, AgentEvent};
pub use changes::{ChangeLedger, FileChange};
pub use mcp::{connect_servers, McpToolAdapter};
pub use tools::{
    approval_channel, ApprovalGate, ApprovalPrompt, ApprovalRequest, Permission, Tool, ToolContext,
    ToolError, ToolOutput, ToolRegistry,
};
