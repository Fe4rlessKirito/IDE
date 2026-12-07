//! Exercises the MCP client against the bundled fake server binary.

use ide_core::config::{McpServerConfig, McpTransportKind};
use ide_mcp::McpClient;

fn config() -> McpServerConfig {
    McpServerConfig {
        name: "echo".into(),
        enabled: true,
        transport: McpTransportKind::Stdio,
        command: Some(env!("CARGO_BIN_EXE_mcp-test-server").to_string()),
        args: Vec::new(),
        env: Vec::new(),
        url: None,
        description: None,
    }
}

#[tokio::test]
async fn initializes_lists_and_calls_a_tool() {
    let mut client = McpClient::spawn(&config()).await.expect("spawn");
    assert!(client.is_initialized());

    let tools = client.list_tools().await.expect("list tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");

    let result = client
        .call_tool("echo", serde_json::json!({ "text": "hello mcp" }))
        .await
        .expect("call tool");

    assert_eq!(result["content"][0]["text"], "hello mcp");
    assert_eq!(result["isError"], false);

    client.shutdown().await;
}
