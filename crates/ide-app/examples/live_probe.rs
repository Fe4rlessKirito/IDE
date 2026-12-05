//! Live provider probe: list OpenRouter models and stream one completion through
//! the real `Core` -> agent -> provider path.
//!
//! Usage (credentials live in the gitignored `agent-test/.env`):
//!
//! ```powershell
//! $env:OPENROUTER_API_KEY = "..."           # or load agent-test/.env
//! $env:TEST_MODEL = "liquid/lfm-3-1.7b:free" # optional; defaults to a free model
//! cargo run -p ide-app --example live_probe
//! ```
//!
//! It is a developer tool, not part of the shipped app. It prints the free-model
//! catalog, then streams a one-sentence reply and reports the tool calls it saw.

use std::time::Duration;

use ide_agent::AgentEvent;
use ide_app::Core;
use ide_core::config::{AccountConfig, Config, RotationStrategy};
use ide_core::message::Message;

#[tokio::main]
async fn main() {
    let model_env = std::env::var("TEST_MODEL").ok();

    let mut config = Config::with_defaults();
    {
        let provider = config
            .providers
            .iter_mut()
            .find(|p| p.id == "openrouter")
            .expect("openrouter provider");
        provider.accounts = vec![AccountConfig::new("free", "OPENROUTER_API_KEY")];
        provider.rotation = RotationStrategy::Sticky;
        if let Some(model) = &model_env {
            provider.default_model = Some(model.clone());
        }
    }

    let core = Core::from_config_with_root(
        config,
        std::env::temp_dir().join("rush-live-sessions"),
    );

    let models = match core.list_models("openrouter").await {
        Ok(models) => models,
        Err(err) => {
            println!("list_models failed: {err}");
            return;
        }
    };
    let free: Vec<String> = models
        .iter()
        .filter(|m| m.contains(":free"))
        .cloned()
        .collect();
    println!("{} models total, {} free", models.len(), free.len());
    for model in free.iter().take(15) {
        println!("  {model}");
    }

    let model = model_env
        .or_else(|| free.iter().find(|m| m.contains("llama-3.3")).cloned())
        .or_else(|| free.first().cloned());
    let Some(model) = model else {
        println!("no free model available");
        return;
    };
    println!("\n>>> streaming from: {model}\n");

    let Some(agent) = core.agent("openrouter", model.clone(), std::env::temp_dir()) else {
        println!("no agent for provider");
        return;
    };
    let agent = agent.with_max_steps(1).with_max_tokens(64);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let forward = tokio::spawn(async move {
        let mut out = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::TextDelta(delta) => {
                    print!("{delta}");
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    out.push_str(&delta);
                }
                AgentEvent::ReasoningDelta(_) => {}
                AgentEvent::ToolCall { name, .. } => println!("\n[tool: {name}]"),
                AgentEvent::ToolResult { name, is_error, .. } => {
                    println!("\n[tool result: {name} error={is_error}]")
                }
                AgentEvent::Restart { reason } => println!("\n[restart: {reason}]"),
                AgentEvent::TurnDone => println!("\n[turn done]"),
                AgentEvent::Error(err) => println!("\n[error: {err}]"),
            }
        }
        out
    });

    let messages = vec![Message::user(
        "Reply with one short friendly sentence.".to_string(),
    )];
    let result = tokio::time::timeout(Duration::from_secs(90), agent.run(messages, Some(tx))).await;
    match result {
        Ok(Ok(_)) => println!("\n[run ok]"),
        Ok(Err(err)) => println!("\n[run error: {err}]"),
        Err(_) => println!("\n[run timed out]"),
    }
    let text = forward.await.unwrap_or_default();
    println!("\n---\nstreamed {} chars", text.chars().count());
}