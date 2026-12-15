//! Agent loop and built-in tools.
//!
//! The agent owns the think -> call tool -> observe loop. It does not know about
//! the GUI: it emits `AgentEvent`s and mutates a message history.

pub mod agent;
pub mod archive;
pub mod changes;
pub mod desktop_tools;
pub mod mcp;
pub mod memory;
pub mod plan;
pub mod symbols;
pub mod tools;

pub use agent::{Agent, AgentError, AgentEvent, FoldConfig, RequestEstimate};
pub use archive::{Archive, ArchiveGroup};
pub use changes::{ChangeLedger, FileChange};
pub use desktop_tools::{DesktopClickTool, DesktopReadTool, DesktopWindowsTool};
pub use ide_provider::TokenUsage;
pub use mcp::{
    connect_servers, connect_with_discovery, CallMcpToolTool, DescribeMcpToolTool, McpConnect,
    McpDiscovery, McpToolAdapter, SearchMcpToolsTool, MCP_DISCOVERY_THRESHOLD,
};
pub use plan::{parse_todos, summarize as summarize_plan, TaskStatus, TodoItem};
pub use symbols::{scan_rust, Symbol, SymbolIndex};
pub use tools::{
    approval_channel, ApprovalGate, ApprovalPrompt, ApprovalRequest, Permission, PermissionMode,
    ReadArchiveTool, ReadSkillTool, ReadSymbolTool, SearchArchiveTool, SearchSymbolsTool, SkillRef,
    TaskTool, Tool, ToolContext, ToolError, ToolOutput, ToolRegistry,
};
