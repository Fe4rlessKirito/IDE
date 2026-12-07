//! Context folding: old interaction groups leave the request view (behind a
//! searchable archive) while the saved history stays complete.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ide_agent::{Agent, FoldConfig, PermissionMode, ToolContext, ToolRegistry};
use ide_core::config::RotationStrategy;
use ide_core::ids::AccountId;
use ide_core::message::{Message, Role};
use ide_provider::{
    Account, AccountPool, ChatEvent, ChatRequest, ChatStream, Credentials, Provider, ProviderError,
    RotatingProvider,
};
use tokio::sync::Mutex;

struct Recording {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    fail_first: bool,
    calls: AtomicUsize,
}

#[async_trait]
impl Provider for Recording {
    fn id(&self) -> &str {
        "mock"
    }

    async fn stream_chat(
        &self,
        _credentials: &Credentials,
        request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().await.push(request.messages);
        if self.fail_first && call == 0 {
            return Err(ProviderError::Api {
                status: 400,
                message: "prompt is too long: maximum context length exceeded".into(),
                retryable: false,
            });
        }
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatEvent::TextDelta("ok".into())),
            Ok(ChatEvent::Done {
                stop_reason: Some("stop".into()),
            }),
        ])))
    }
}

fn rotating(provider: Recording) -> Arc<RotatingProvider> {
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
    Arc::new(RotatingProvider::new(
        Arc::new(provider),
        Arc::new(Mutex::new(pool)),
    ))
}

/// `groups` user/assistant pairs, each padded so token estimates are realistic.
fn long_history(groups: usize) -> Vec<Message> {
    let mut messages = Vec::new();
    for i in 0..groups {
        messages.push(Message::user(format!(
            "request {i} {}",
            "needle".repeat(150)
        )));
        messages.push(Message::assistant(format!(
            "answer {i} {}",
            "padding".repeat(150)
        )));
    }
    messages
}

fn root() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("rush-fold-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    root
}

#[tokio::test]
async fn folds_old_groups_but_keeps_the_full_history() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        rotating(Recording {
            seen: seen.clone(),
            fail_first: false,
            calls: AtomicUsize::new(0),
        }),
        Arc::new(ToolRegistry::with_builtins()),
        "mock",
        root(),
    )
    .with_input_budget(8_000);

    let history = long_history(30);
    let original = history.len();
    let returned = agent.run(history, None).await.expect("turn completes");

    // The saved history only grew by the final assistant reply.
    assert_eq!(returned.len(), original + 1);
    assert_eq!(
        returned[0].text_content(),
        "request 0 ".to_string() + &"needle".repeat(150)
    );

    let requests = seen.lock().await;
    assert_eq!(requests.len(), 1);
    let view = &requests[0];
    assert!(
        view[0].text_content().contains("Archived context"),
        "first request carries the archive block"
    );
    // Five newest groups (user+assistant) stay verbatim after the block.
    assert_eq!(view.len(), 1 + 5 * 2, "block + five groups: {}", view.len());
    assert!(
        view[1].text_content().starts_with("request 25"),
        "{}",
        view[1].text_content()
    );
    assert_eq!(view.last().unwrap().role, Role::Assistant);
    assert_eq!(
        view.last().unwrap().text_content(),
        "answer 29 ".to_string() + &"padding".repeat(150)
    );
}

#[tokio::test]
async fn keeps_extra_groups_while_they_fit_the_target() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        rotating(Recording {
            seen: seen.clone(),
            fail_first: false,
            calls: AtomicUsize::new(0),
        }),
        Arc::new(ToolRegistry::with_builtins()),
        "mock",
        root(),
    )
    .with_input_budget(8_000)
    // Keep at least 2 groups, but allow more while under 40% of the budget.
    .with_folding(FoldConfig {
        enabled: true,
        trigger_pct: 50,
        target_pct: 40,
        keep_recent_groups: 2,
    });

    agent
        .run(long_history(20), None)
        .await
        .expect("turn completes");
    let requests = seen.lock().await;
    let view = &requests[0];
    assert!(view[0].text_content().contains("Archived context"));
    let kept_groups = (view.len() - 1) / 2;
    assert!(
        kept_groups > 2,
        "target headroom keeps extra recent groups, kept {kept_groups}"
    );
    assert!(kept_groups < 20);
}

#[tokio::test]
async fn context_length_error_folds_harder_and_retries() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        rotating(Recording {
            seen: seen.clone(),
            fail_first: true,
            calls: AtomicUsize::new(0),
        }),
        Arc::new(ToolRegistry::with_builtins()),
        "mock",
        root(),
    )
    // Large enough not to trigger a fold up front.
    .with_input_budget(1_000_000);

    let history = long_history(10);
    agent.run(history, None).await.expect("retry completes");

    let requests = seen.lock().await;
    assert_eq!(requests.len(), 2, "one rejected request, one retry");
    assert!(
        !requests[0][0].text_content().contains("Archived context"),
        "first attempt was not folded"
    );
    assert!(
        requests[1][0].text_content().contains("Archived context"),
        "retry folds the history"
    );
    // Aggressive retry keeps only the newest group.
    assert_eq!(requests[1].len(), 3, "block + newest group");
}

#[tokio::test]
async fn archive_tools_read_folded_groups() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        rotating(Recording {
            seen: seen.clone(),
            fail_first: false,
            calls: AtomicUsize::new(0),
        }),
        Arc::new(ToolRegistry::with_builtins()),
        "mock",
        root(),
    )
    .with_input_budget(8_000);

    agent
        .run(long_history(30), None)
        .await
        .expect("turn completes");

    // The archive is owned by the agent; exercise the tools through a context
    // wired the same way (the agent's own archive is rebuilt during the run).
    let registry = ToolRegistry::with_builtins();
    let archive = Arc::new(std::sync::Mutex::new(ide_agent::Archive::build(
        &long_history(30),
    )));
    let ctx = ToolContext {
        root: root(),
        mode: PermissionMode::Plan,
        archive: Some(archive),
        ..Default::default()
    };

    let found = registry
        .call(
            &ctx,
            "search_archive",
            serde_json::json!({"query": "request 3"}),
        )
        .await
        .expect("search runs");
    assert!(found.contains("#3"), "{found}");

    let group = registry
        .call(&ctx, "read_archive", serde_json::json!({"id": "#3"}))
        .await
        .expect("read runs");
    assert!(group.contains("request 3"), "{group}");
    assert!(group.contains("answer 3"), "{group}");
}
