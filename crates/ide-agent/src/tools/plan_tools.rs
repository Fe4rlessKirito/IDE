//! The todo_write plan tool.

use super::*;

/// Records the agent's task plan. The plan lives in the conversation (as this
/// tool call), so it needs no shared state — the frontend reads the input.
pub struct TodoWriteTool;

#[async_trait]
impl Tool for TodoWriteTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "todo_write".into(),
            description:
                "Record or update the task plan for multi-step work. Pass the full list every \
                 time; each item has `content`, a `status` (pending / in_progress / completed) \
                 and an optional present-tense `active_form` shown while it runs. Keep exactly \
                 one task in_progress."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string", "description": "Imperative task, e.g. \"Add the parser\"." },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                "active_form": { "type": "string", "description": "Present-continuous form, e.g. \"Adding the parser\"." }
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        let todos = crate::plan::parse_todos(&input).map_err(ToolError::InvalidInput)?;
        Ok(crate::plan::summarize(&todos))
    }
}
