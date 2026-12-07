//! Exercises the full agent loop: model asks for a tool, the agent executes it,
//! then the model produces a final answer.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ide_agent::{Agent, PermissionMode, TaskTool, Tool, ToolContext, ToolRegistry};
use ide_core::config::RotationStrategy;
use ide_core::ids::AccountId;
use ide_core::message::{ContentBlock, Message, Role};
use ide_provider::{
    Account, AccountPool, ChatEvent, ChatRequest, ChatStream, Credentials, Provider, ProviderError,
    RotatingProvider,
};
use tokio::sync::Mutex;

/// First turn: request `write_file`. Second turn: final text.
struct ToolThenText {
    calls: AtomicUsize,
}

#[async_trait]
impl Provider for ToolThenText {
    fn id(&self) -> &str {
        "mock"
    }

    async fn stream_chat(
        &self,
        _credentials: &Credentials,
        _request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            let input = serde_json::json!({
                "path": "hello.txt",
                "content": "from the agent"
            });
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(ChatEvent::ToolCallStart {
                    id: "call_1".into(),
                    name: "write_file".into(),
                }),
                Ok(ChatEvent::ToolCallArgsDelta {
                    id: "call_1".into(),
                    delta: input.to_string(),
                }),
                Ok(ChatEvent::ToolCallEnd {
                    id: "call_1".into(),
                    input,
                }),
                Ok(ChatEvent::Done {
                    stop_reason: Some("tool_calls".into()),
                }),
            ])))
        } else {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(ChatEvent::TextDelta("wrote the file".into())),
                Ok(ChatEvent::Done {
                    stop_reason: Some("stop".into()),
                }),
            ])))
        }
    }
}

#[tokio::test]
async fn agent_executes_tool_then_answers() {
    let root = std::env::temp_dir().join(format!("rush-agent-loop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let account = Account {
        id: AccountId::new(),
        label: "test".into(),
        api_key: Some("k".into()),
        base_url: None,
        model: None,
        priority: 0,
        weight: 1,
    };
    let pool = AccountPool::new(vec![account], RotationStrategy::Sticky);
    let rotating = Arc::new(RotatingProvider::new(
        Arc::new(ToolThenText {
            calls: AtomicUsize::new(0),
        }),
        Arc::new(Mutex::new(pool)),
    ));

    let agent = Agent::new(
        rotating,
        Arc::new(ToolRegistry::with_builtins()),
        "mock",
        root.clone(),
    );

    let messages = agent
        .run(vec![Message::user("write hello.txt")], None)
        .await
        .expect("agent completes");

    let written = std::fs::read_to_string(root.join("hello.txt")).expect("tool wrote the file");
    assert_eq!(written, "from the agent");

    assert!(
        messages.iter().any(|message| {
            message.role == Role::Tool
                && message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
        }),
        "history should contain a tool result"
    );

    let last = messages.last().expect("non-empty history");
    assert_eq!(last.role, Role::Assistant);
    assert_eq!(last.text_content(), "wrote the file");

    let _ = std::fs::remove_dir_all(&root);
}

/// A provider that answers every turn with one line of text.
struct Says {
    text: String,
    calls: AtomicUsize,
}

#[async_trait]
impl Provider for Says {
    fn id(&self) -> &str {
        "mock"
    }

    async fn stream_chat(
        &self,
        _credentials: &Credentials,
        _request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let text = self.text.clone();
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatEvent::TextDelta(text)),
            Ok(ChatEvent::Done {
                stop_reason: Some("stop".into()),
            }),
        ])))
    }
}

#[tokio::test]
async fn task_tool_runs_a_focused_subagent() {
    let root = std::env::temp_dir().join(format!("rush-task-tool-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let account = Account {
        id: AccountId::new(),
        label: "test".into(),
        api_key: Some("k".into()),
        base_url: None,
        model: None,
        priority: 0,
        weight: 1,
    };
    let pool = AccountPool::new(vec![account], RotationStrategy::Sticky);
    let rotating = Arc::new(RotatingProvider::new(
        Arc::new(Says {
            text: "all done".into(),
            calls: AtomicUsize::new(0),
        }),
        Arc::new(Mutex::new(pool)),
    ));

    let base = Arc::new(ToolRegistry::with_builtins());
    let tool = TaskTool::new(rotating, base, "mock");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: None,
        ledger: None,
        mode: PermissionMode::Auto,
        ..Default::default()
    };

    let report = tool
        .run(
            &ctx,
            serde_json::json!({ "prompt": "investigate", "description": "Probe" }),
        )
        .await
        .expect("sub-agent runs");

    assert!(report.contains("Probe"), "report keeps the label: {report}");
    assert!(
        report.contains("all done"),
        "report carries the summary: {report}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
