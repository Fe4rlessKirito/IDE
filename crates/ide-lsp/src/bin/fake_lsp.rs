//! A tiny fake language server used by the end-to-end test.
//!
//! Speaks framed JSON-RPC on stdio: answers `initialize`, `hover`, `definition`,
//! `completion` and `shutdown`, and emits one diagnostic when a document opens.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn main() {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();

    while let Some(body) = read_frame(&mut input) {
        let Ok(message) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if let Some(id) = message.get("id").cloned() {
            let result = match method.as_str() {
                "initialize" => json!({ "capabilities": { "textDocumentSync": 2 } }),
                "textDocument/hover" => {
                    json!({ "contents": { "kind": "plaintext", "value": "fake hover" } })
                }
                "textDocument/definition" => json!([{
                    "uri": "file:///fake/target.rs",
                    "range": {
                        "start": { "line": 3, "character": 0 },
                        "end": { "line": 3, "character": 4 }
                    }
                }]),
                "textDocument/completion" => json!([
                    { "label": "println!", "insertText": "println!", "detail": "macro", "documentation": "Print to stdout." },
                    { "label": "panic!", "insertText": "panic!", "data": { "id": "panic" } }
                ]),
                "completionItem/resolve" => {
                    let mut item = message
                        .get("params")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    item.insert("documentation".into(), json!("Resolved documentation."));
                    Value::Object(item)
                }
                "textDocument/signatureHelp" => {
                    json!({ "signatures": [{ "label": "fn f(a: i32) -> i32" }] })
                }
                "textDocument/documentSymbol" => json!([{
                    "name": "main",
                    "kind": 12,
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 10 }
                    }
                }]),
                "textDocument/formatting" => json!([{
                    "range": {
                        "start": { "line": 0, "character": 0 },
                        "end": { "line": 0, "character": 4 }
                    },
                    "newText": "formatted"
                }]),
                "textDocument/rename" => json!({
                    "changes": {
                        "file:///fake/a.rs": [{
                            "range": {
                                "start": { "line": 0, "character": 3 },
                                "end": { "line": 0, "character": 7 }
                            },
                            "newText": "renamed"
                        }]
                    }
                }),
                "textDocument/references" => json!([
                    {
                        "uri": "file:///fake/a.rs",
                        "range": {
                            "start": { "line": 0, "character": 3 },
                            "end": { "line": 0, "character": 7 }
                        }
                    },
                    {
                        "uri": "file:///fake/b.rs",
                        "range": {
                            "start": { "line": 5, "character": 1 },
                            "end": { "line": 5, "character": 5 }
                        }
                    }
                ]),
                "textDocument/typeDefinition" => json!([{
                    "uri": "file:///fake/types.rs",
                    "range": {
                        "start": { "line": 2, "character": 0 },
                        "end": { "line": 2, "character": 3 }
                    }
                }]),
                "textDocument/implementation" => json!([{
                    "uri": "file:///fake/impl.rs",
                    "range": {
                        "start": { "line": 7, "character": 0 },
                        "end": { "line": 7, "character": 3 }
                    }
                }]),
                "workspace/symbol" => json!([
                    {
                        "name": "FakeSymbol",
                        "kind": 12,
                        "location": {
                            "uri": "file:///fake/lib.rs",
                            "range": {
                                "start": { "line": 9, "character": 0 },
                                "end": { "line": 9, "character": 10 }
                            }
                        }
                    }
                ]),
                "textDocument/codeAction" => json!([{
                    "title": "Fix it",
                    "edit": {
                        "changes": {
                            "file:///fake/a.rs": [{
                                "range": {
                                    "start": { "line": 0, "character": 0 },
                                    "end": { "line": 0, "character": 2 }
                                },
                                "newText": "fixed"
                            }]
                        }
                    }
                }]),
                "shutdown" => Value::Null,
                _ => Value::Null,
            };
            write_frame(
                &mut output,
                &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            );
        } else if method == "textDocument/didOpen" {
            let uri = message
                .pointer("/params/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            write_frame(
                &mut output,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": {
                        "uri": uri,
                        "diagnostics": [{
                            "range": {
                                "start": { "line": 0, "character": 0 },
                                "end": { "line": 0, "character": 2 }
                            },
                            "severity": 1,
                            "message": "fake error"
                        }]
                    }
                }),
            );
        }
    }
}

fn read_frame(input: &mut impl BufRead) -> Option<String> {
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
    }
    let mut body = vec![0u8; length];
    input.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

fn write_frame(output: &mut impl Write, value: &Value) {
    let body = value.to_string();
    let _ = write!(output, "Content-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = output.flush();
}
