//! Agent loop and built-in tools.
//!
//! The agent owns the think -> call tool -> observe loop. It does not know about
//! the GUI: it emits `AgentEvent`s and mutates a message history.

pub mod agent;
pub mod changes;
pub mod mcp;
pub mod plan;
pub mod tools;

pub use agent::{Agent, AgentError, AgentEvent, RequestEstimate};
pub use changes::{ChangeLedger, FileChange};
pub use ide_provider::TokenUsage;
pub use mcp::{
    connect_servers, connect_with_discovery, CallMcpToolTool, DescribeMcpToolTool, McpConnect,
    McpDiscovery, McpToolAdapter, SearchMcpToolsTool, MCP_DISCOVERY_THRESHOLD,
};
pub use plan::{parse_todos, summarize as summarize_plan, TaskStatus, TodoItem};
pub use tools::{
    approval_channel, ApprovalGate, ApprovalPrompt, ApprovalRequest, Permission, PermissionMode,
    TaskTool, Tool, ToolContext, ToolError, ToolOutput, ToolRegistry,
};
