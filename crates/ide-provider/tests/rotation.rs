//! End-to-end-ish tests for streaming and account rotation.
//!
//! These use a tiny raw HTTP server (no mock framework) so the real `reqwest` +
//! `eventsource-stream` path is exercised, and a scripted provider to force a
//! mid-stream failure deterministically.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use async_trait::async_trait;
use futures::StreamExt;
use ide_core::config::RotationStrategy;
use ide_core::ids::AccountId;
use ide_core::message::Message;
use ide_provider::{
    Account, AccountPool, ChatEvent, ChatRequest, ChatStream, Credentials, OpenAiProvider,
    Provider, ProviderError, RotatingProvider,
};
use tokio::sync::Mutex;

struct MockServer {
    base: String,
    _handle: JoinHandle<()>,
}

/// Bind an ephemeral port and answer successive connections with the given raw
/// HTTP responses.
fn serve(responses: Vec<String>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = std::thread::spawn(move || {
        for response in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    MockServer {
        base: format!("http://{addr}/v1"),
        _handle: handle,
    }
}

fn status_response(status: u16, reason: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn sse_response(chunks: &[&str]) -> String {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str("data: ");
        body.push_str(chunk);
        body.push_str("\n\n");
    }
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{body}"
    )
}

fn account(label: &str, base: &str) -> Account {
    Account {
        id: AccountId::new(),
        label: label.into(),
        api_key: Some("test-key".into()),
        base_url: Some(base.into()),
        model: None,
        priority: 0,
        weight: 1,
    }
}

const TEXT_HE: &str = r#"{"choices":[{"index":0,"delta":{"content":"he"}}]}"#;
const TEXT_LLO: &str = r#"{"choices":[{"index":0,"delta":{"content":"llo"}}]}"#;
const FINISH: &str = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;

#[tokio::test]
async fn openai_sse_stream_is_parsed() {
    let server = serve(vec![sse_response(&[TEXT_HE, TEXT_LLO, FINISH, "[DONE]"])]);
    let provider = OpenAiProvider::new("mock", server.base.clone());

    let mut stream = provider
        .stream_chat(
            &Credentials {
                api_key: Some("k".into()),
                base_url: None,
            },
            ChatRequest::new("model", vec![Message::user("hi")]),
        )
        .await
        .expect("stream starts");

    let mut text = String::new();
    let mut done = false;
    while let Some(event) = stream.next().await {
        match event.expect("event ok") {
            ChatEvent::TextDelta(delta) => text.push_str(&delta),
            ChatEvent::Done { .. } => done = true,
            _ => {}
        }
    }

    assert_eq!(text, "hello");
    assert!(done, "expected a Done event");
}

#[tokio::test]
async fn rotates_to_next_account_on_429() {
    let server = serve(vec![
        status_response(429, "Too Many Requests", r#"{"error":"rate limited"}"#),
        sse_response(&[TEXT_HE, TEXT_LLO, FINISH]),
    ]);

    let pool = AccountPool::new(
        vec![
            account("first", &server.base),
            account("second", &server.base),
        ],
        RotationStrategy::RoundRobin,
    );
    let rotating = RotatingProvider::new(
        Arc::new(OpenAiProvider::new("mock", "http://unused")),
        Arc::new(Mutex::new(pool)),
    );

    let mut stream = rotating.stream_chat(ChatRequest::new("model", vec![Message::user("hi")]));

    let mut restarted = false;
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        match event.expect("event ok") {
            ChatEvent::Restart { .. } => restarted = true,
            ChatEvent::TextDelta(delta) => text.push_str(&delta),
            _ => {}
        }
    }

    assert!(restarted, "expected a Restart event after the 429");
    assert_eq!(text, "hello", "second account should produce the answer");
}

/// A provider that fails mid-stream on the first attempt and succeeds on the
/// second, to exercise rotation after tokens have already been emitted.
struct ScriptedProvider {
    attempts: AtomicUsize,
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn id(&self) -> &str {
        "scripted"
    }

    async fn stream_chat(
        &self,
        _credentials: &Credentials,
        _request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(ChatEvent::TextDelta("partial".into())),
                Err(ProviderError::Api {
                    status: 503,
                    message: "backend died".into(),
                    retryable: true,
                }),
            ])))
        } else {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(ChatEvent::TextDelta("good".into())),
                Ok(ChatEvent::Done { stop_reason: None }),
            ])))
        }
    }
}

#[tokio::test]
async fn restarts_after_mid_stream_failure() {
    let pool = AccountPool::new(
        vec![account("a", "http://unused"), account("b", "http://unused")],
        RotationStrategy::RoundRobin,
    );
    let rotating = RotatingProvider::new(
        Arc::new(ScriptedProvider {
            attempts: AtomicUsize::new(0),
        }),
        Arc::new(Mutex::new(pool)),
    );

    let mut stream = rotating.stream_chat(ChatRequest::new("model", vec![Message::user("hi")]));

    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("event ok"));
    }

    let restarts = events
        .iter()
        .filter(|e| matches!(e, ChatEvent::Restart { .. }))
        .count();
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            ChatEvent::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();

    assert_eq!(restarts, 1, "expected exactly one restart");
    assert_eq!(text, "partialgood");
}

#[tokio::test]
async fn openai_probe_reports_model_count() {
    let body = r#"{"data":[{"id":"a"},{"id":"b"}]}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let server = serve(vec![response]);
    let provider = OpenAiProvider::new("mock", server.base.clone());

    let message = provider
        .probe(
            &Credentials {
                api_key: Some("k".into()),
                base_url: None,
            },
            "model",
        )
        .await
        .expect("probe succeeds");

    assert!(message.contains('2'), "unexpected probe message: {message}");
}
