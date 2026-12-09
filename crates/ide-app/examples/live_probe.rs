//! Live provider probe: list models and stream one completion through the real
//! `Core` -> agent -> provider path.
//!
//! Usage (credentials live in the gitignored `agent-test/.env`):
//!
//! ```powershell
//! $env:OPENROUTER_API_KEY = "..."            # or OPENAI_API_KEY for TEST_PROVIDER=openai
//! $env:TEST_PROVIDER = "openai"              # optional; default "openrouter"
//! $env:TEST_MODEL = "gpt-..."                # optional; defaults sensibly
//! $env:TEST_LIST_ONLY = "1"                  # list models and exit
//! cargo run -p ide-app --example live_probe
//! ```
//!
//! It is a developer tool, not part of the shipped app.

use std::time::Duration;

use ide_agent::AgentEvent;
use ide_app::Core;
use ide_core::config::{AccountConfig, Config, ProviderConfig, ProviderKind, RotationStrategy};
use ide_core::message::Message;

#[tokio::main]
async fn main() {
    let provider_id = std::env::var("TEST_PROVIDER").unwrap_or_else(|_| "openrouter".into());
    let model_env = std::env::var("TEST_MODEL").ok();
    let list_only = std::env::var_os("TEST_LIST_ONLY").is_some();

    let mut config = Config::with_defaults();
    if !config.providers.iter().any(|p| p.id == provider_id) {
        let mut provider = ProviderConfig::new(provider_id.clone(), ProviderKind::OpenAiCompatible);
        provider.base_url = Some("https://api.openai.com/v1".into());
        provider.rotation = RotationStrategy::Sticky;
        config.providers.push(provider);
    }
    let key_env = match provider_id.as_str() {
        "openai" => "OPENAI_API_KEY",
        _ => "OPENROUTER_API_KEY",
    };
    {
        let provider = config
            .providers
            .iter_mut()
            .find(|p| p.id == provider_id)
            .expect("provider present");
        provider.accounts = vec![AccountConfig::new("test", key_env)];
        provider.rotation = RotationStrategy::Sticky;
        if let Some(model) = &model_env {
            provider.default_model = Some(model.clone());
        }
    }

    let core = Core::from_config_with_root(config, std::env::temp_dir().join("rush-live-sessions"));

    println!("provider: {provider_id}  (api key env: {key_env})");
    let models = match core.list_models(&provider_id).await {
        Ok(models) => models,
        Err(err) => {
            println!("list_models failed: {err}");
            return;
        }
    };
    let is_openrouter = provider_id == "openrouter";
    let candidates: Vec<String> = if is_openrouter {
        models
            .iter()
            .filter(|m| m.contains(":free"))
            .cloned()
            .collect()
    } else {
        models.clone()
    };
    println!(
        "{} models total, {} candidates",
        models.len(),
        candidates.len()
    );
    let shown = if list_only { candidates.len() } else { 20 };
    for model in candidates.iter().take(shown) {
        println!("  {model}");
    }

    if list_only {
        return;
    }

    let model = model_env
        .or_else(|| {
            candidates
                .iter()
                .find(|m| m.to_ascii_lowercase().contains("luna"))
                .cloned()
        })
        .or_else(|| {
            is_openrouter
                .then(|| candidates.iter().find(|m| m.contains("llama-3.3")).cloned())
                .flatten()
        })
        .or_else(|| candidates.first().cloned());
    let Some(model) = model else {
        println!("no model available");
        return;
    };
    println!("\n>>> streaming from: {model}\n");

    let Some(agent) = core.agent(&provider_id, model.clone(), std::env::temp_dir()) else {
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
                AgentEvent::Usage(usage) => println!(
                    "\n[usage: {} in / {} out]",
                    usage.input_tokens, usage.output_tokens
                ),
                AgentEvent::TurnDone => println!("\n[turn done]"),
                AgentEvent::Error(err) => println!("\n[error: {err}]"),
                AgentEvent::Estimate(estimate) => println!(
                    "\n[estimate: {} system / {} conversation / {} tools]",
                    estimate.system, estimate.conversation, estimate.tools
                ),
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
