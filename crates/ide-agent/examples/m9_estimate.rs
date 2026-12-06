//! M9 step 6 — compare the input-token cost of tool schemas when a large MCP
//! server is injected **directly** vs. behind **per-server discovery**
//! (`search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool`).
//!
//! This is the offline half of the measurement: it needs no API key and no
//! network, so it is reproducible. It answers the gate question for step 5 —
//! *are tool schemas a meaningful share of the input?* — by reusing the real
//! [`RequestEstimate`] that the agent logs at debug level.
//!
//! Run: `cargo run -p ide-agent --example m9_estimate`

use ide_agent::RequestEstimate;
use ide_core::message::Message;
use ide_provider::{ChatRequest, ToolSchema};
use serde_json::json;

fn schema(name: &str, description: &str) -> ToolSchema {
    ToolSchema {
        name: name.into(),
        description: description.into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to operate on." },
                "content": { "type": "string", "description": "Content to write." },
                "options": {
                    "type": "object",
                    "properties": {
                        "recursive": { "type": "boolean" },
                        "encoding": { "type": "string", "enum": ["utf8", "utf16"] }
                    }
                }
            },
            "required": ["path"]
        }),
    }
}

/// The built-in tools the agent always ships.
fn builtins() -> Vec<ToolSchema> {
    vec![
        schema("read_file", "Read a file's contents."),
        schema("write_file", "Write content to a file."),
        schema("list_dir", "List a directory."),
        schema("replace_in_file", "Replace a string in a file."),
        schema("todo_write", "Update the task plan."),
    ]
}

/// Three small meta-tools that stand in for an arbitrarily large MCP catalog.
fn discovery_meta_tools() -> Vec<ToolSchema> {
    vec![
        schema("search_mcp_tools", "Search the connected MCP tool catalog."),
        schema("describe_mcp_tool", "Fetch one MCP tool's full schema."),
        ToolSchema {
            name: "call_mcp_tool".into(),
            description: "Call a discovered MCP tool with JSON arguments.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["tool", "arguments"]
            }),
        },
    ]
}

/// A synthetic MCP catalog of `n` tools with realistically verbose schemas.
fn mcp_catalog(n: usize) -> Vec<ToolSchema> {
    (0..n)
        .map(|i| {
            schema(
                &format!("mcp_server_tool_{i:02}"),
                &format!(
                    "Performs operation {i} against the remote service, with pagination, \
                     filtering, sorting and an optional async mode; returns structured JSON."
                ),
            )
        })
        .collect()
}

fn main() {
    let system = Some(
        "You are a coding agent operating an IDE. Prefer reading before editing. \
         Keep the plan updated. Ask before destructive actions."
            .repeat(12),
    );
    let messages = vec![
        Message::user("Refactor the parser, then run the workspace tests."),
        Message::assistant("Let me look at the parser first."),
        Message::user("Also check the lexer for the same bug."),
    ];

    println!("M9 step 6 — tool-schema share of input tokens (offline estimate)\n");
    println!(
        "{:>6}  {:>8}  {:>8}  {:>8}  {:>9}  {:>10}  {:>8}",
        "tools", "system", "convo", "schemas", "total", "schema %", "saved"
    );

    for count in [4usize, 8, 16, 32, 64] {
        let mut direct = ChatRequest::new("m9", messages.clone());
        direct.system = system.clone();
        direct.tools = builtins();
        direct.tools.extend(mcp_catalog(count));

        let mut discovery = ChatRequest::new("m9", messages.clone());
        discovery.system = system.clone();
        discovery.tools = builtins();
        discovery.tools.extend(discovery_meta_tools());

        let d = RequestEstimate::of(&direct);
        let s = RequestEstimate::of(&discovery);
        let pct = if d.total() == 0 {
            0.0
        } else {
            d.tools as f64 / d.total() as f64 * 100.0
        };
        let saved = d.total().saturating_sub(s.total());
        let saved_pct = if d.total() == 0 {
            0.0
        } else {
            saved as f64 / d.total() as f64 * 100.0
        };

        println!(
            "{count:>6}  {:>8}  {:>8}  {:>8}  {:>9}  {:>8.1}%  {saved:>4} ({saved_pct:>4.1}%)",
            d.system,
            d.conversation,
            d.tools,
            d.total(),
            pct
        );
    }

    println!(
        "\nReading: the 'schemas' column is the per-request cost of shipping every \
         MCP tool definition. Discovery trades it for three small meta-tools; the \
         'saved' column is how much input that removes at each catalog size."
    );
}
