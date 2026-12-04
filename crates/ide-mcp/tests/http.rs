//! Verifies the Streamable-HTTP MCP client against a tiny mock server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use ide_core::config::{McpServerConfig, McpTransportKind};
use ide_mcp::McpHttpClient;
use serde_json::{json, Value};

/// Serves one JSON-RPC response per POST. Echoes the request id and returns a
/// result that satisfies initialize, tools/list and tools/call.
fn spawn_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };

            let mut data = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let Ok(read) = stream.read(&mut buf) else {
                    break;
                };
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..read]);
                if let Some(header_end) = find(&data, b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&data[..header_end]).to_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if data.len() >= header_end + 4 + length {
                        break;
                    }
                }
            }

            let text = String::from_utf8_lossy(&data);
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
            let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let id = request.get("id").cloned().unwrap_or(Value::Null);

            let (status, response_body) = if id.is_null() {
                ("202 Accepted", String::new())
            } else {
                let result = json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "serverInfo": { "name": "http-test", "version": "0.1.0" },
                    "tools": [{
                        "name": "echo",
                        "description": "Echo text.",
                        "inputSchema": { "type": "object" }
                    }],
                    "content": [{ "type": "text", "text": "hello from http" }],
                    "isError": false
                });
                (
                    "200 OK",
                    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
                )
            };

            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.as_bytes().len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    format!("http://{addr}/mcp")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[tokio::test]
async fn initializes_lists_and_calls_over_http() {
    let url = spawn_server();
    let config = McpServerConfig {
        name: "remote".into(),
        enabled: true,
        transport: McpTransportKind::Http,
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        url: Some(url),
    };

    let mut client = McpHttpClient::connect(&config).await.expect("connect");
    assert!(client.is_initialized());

    let tools = client.list_tools().await.expect("list tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");

    let result = client
        .call_tool("echo", json!({ "text": "ping" }))
        .await
        .expect("call tool");
    assert_eq!(result["content"][0]["text"], "hello from http");
}
