//! The task (sub-agent delegation) tool.

use super::*;

/// Delegate a self-contained subtask to a fresh agent with isolated context.
///
/// The sub-agent shares the workspace root, the approval gate and the change
/// ledger, but gets a clean history and no `task` tool of its own (so it cannot
/// recurse). Its final message is returned as the tool result.
pub struct TaskTool {
    provider: Arc<RotatingProvider>,
    registry: Arc<ToolRegistry>,
    model: String,
}

impl TaskTool {
    pub fn new(
        provider: Arc<RotatingProvider>,
        registry: Arc<ToolRegistry>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            registry,
            model: model.into(),
        }
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "task".into(),
            description:
                "Delegate a self-contained subtask to a focused sub-agent with its own context, \
                 then get a concise report back. Use it for research or a bounded chunk of work \
                 that can run without the full conversation history."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "A complete, self-contained description of the task." },
                    "description": { "type": "string", "description": "A short 3-5 word label for the task." }
                },
                "required": ["prompt"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let prompt = require_str(&input, "prompt")?;
        let description = input.get("description").and_then(Value::as_str);

        let mut agent = Agent::new(
            self.provider.clone(),
            self.registry.clone(),
            self.model.clone(),
            ctx.root.clone(),
        )
        .with_system(
            "You are a focused sub-agent working on one delegated task. Use the tools to \
             investigate and make the change, then reply with a short report of what you did \
             and anything the caller still needs to do. Do not ask questions.",
        )
        .with_max_steps(12)
        .with_mode(ctx.mode)
        .with_skills(ctx.skills.clone())
        .with_app_memory(ctx.app_memory.clone())
        .with_allowed_paths(ctx.allowed_paths.clone());
        if let Some(gate) = &ctx.approvals {
            agent = agent.with_approvals(gate.clone());
        }
        if let Some(ledger) = &ctx.ledger {
            agent = agent.with_ledger(ledger.clone());
        }

        let history = agent
            .run(vec![Message::user(prompt)], None)
            .await
            .map_err(|err| ToolError::Failed(err.to_string()))?;

        let summary = history
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant)
            .map(Message::text_content)
            .unwrap_or_default();
        let summary = summary.trim();
        if summary.is_empty() {
            return Ok("sub-agent finished without a written summary".into());
        }

        Ok(match description {
            Some(label) if !label.trim().is_empty() => format!("{label}\n\n{summary}"),
            _ => summary.to_string(),
        })
    }
}
