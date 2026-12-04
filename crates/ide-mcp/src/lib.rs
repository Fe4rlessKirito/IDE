//! Minimal Model Context Protocol client (JSON-RPC 2.0 over stdio).
//!
//! Scope of this skeleton: spawn a server, initialize, list tools and call a
//! tool. HTTP transport, resources, prompts and notifications are stubbed as the
//! next milestone. Keeping the transport behind one struct makes adding them
//! mechanical.

pub mod client;
pub mod http;

pub use client::{McpClient, McpConnection, McpError, McpTool};
pub use http::McpHttpClient;
