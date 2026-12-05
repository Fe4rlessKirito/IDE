//! Structured task plans.
//!
//! A plan is just an ordered list of [`TodoItem`]s. The agent keeps it in sync
//! with the `todo_write` tool; the frontend renders it as a checklist. Nothing
//! here touches the UI or the filesystem, so a daemon or TUI can reuse it.

use serde_json::Value;

/// Where a task sits in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

impl TaskStatus {
    /// The canonical wire name used by the tool schema.
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Completed => "completed",
        }
    }

    /// Parse a status, tolerating the near-miss spellings models produce.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace(['-', ' '], "_") {
            s if s == "pending" || s == "todo" || s == "open" => Some(TaskStatus::Pending),
            s if s == "in_progress" || s == "inprogress" || s == "active" || s == "doing" => {
                Some(TaskStatus::InProgress)
            }
            s if s == "completed" || s == "complete" || s == "done" => Some(TaskStatus::Completed),
            _ => None,
        }
    }
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    /// Imperative description, e.g. "Add the todo_write tool".
    pub content: String,
    pub status: TaskStatus,
    /// Present-continuous form shown while the task is in progress,
    /// e.g. "Adding the todo_write tool".
    pub active_form: Option<String>,
}

impl TodoItem {
    pub fn new(content: impl Into<String>, status: TaskStatus) -> Self {
        Self {
            content: content.into(),
            status,
            active_form: None,
        }
    }

    /// The label to display right now: the active form while running, else the
    /// plain content.
    pub fn display(&self) -> &str {
        if self.status == TaskStatus::InProgress {
            self.active_form.as_deref().unwrap_or(&self.content)
        } else {
            &self.content
        }
    }
}

/// Parse the `todos` array a model passes to `todo_write`.
///
/// The whole list is replaced on each call, so a caller can drop the previous
/// plan and keep this one.
pub fn parse_todos(input: &Value) -> Result<Vec<TodoItem>, String> {
    let Some(array) = input.get("todos") else {
        return Err("missing `todos` array".into());
    };
    let Some(array) = array.as_array() else {
        return Err("`todos` must be an array".into());
    };

    let mut todos = Vec::with_capacity(array.len());
    for (index, entry) in array.iter().enumerate() {
        let content = entry
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| format!("todo[{index}] is missing non-empty `content`"))?
            .to_string();
        let status = entry
            .get("status")
            .and_then(Value::as_str)
            .and_then(TaskStatus::parse)
            .ok_or_else(|| format!("todo[{index}] has an invalid `status`"))?;
        let active_form = entry
            .get("active_form")
            .or_else(|| entry.get("activeForm"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        todos.push(TodoItem {
            content,
            status,
            active_form,
        });
    }
    Ok(todos)
}

/// A compact, model-readable rendering used as the tool's result text.
pub fn summarize(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "plan cleared".into();
    }
    let done = todos
        .iter()
        .filter(|t| t.status == TaskStatus::Completed)
        .count();
    let mut out = format!("plan updated ({done}/{} done)\n", todos.len());
    for todo in todos {
        let mark = match todo.status {
            TaskStatus::Completed => "[x]",
            TaskStatus::InProgress => "[>]",
            TaskStatus::Pending => "[ ]",
        };
        out.push_str(mark);
        out.push(' ');
        out.push_str(&todo.content);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_full_plan() {
        let input = json!({
            "todos": [
                { "content": "Read config", "status": "completed" },
                { "content": "Add tool", "status": "in_progress", "active_form": "Adding tool" },
                { "content": "Wire UI", "status": "pending" }
            ]
        });
        let todos = parse_todos(&input).unwrap();
        assert_eq!(todos.len(), 3);
        assert_eq!(todos[1].status, TaskStatus::InProgress);
        assert_eq!(todos[1].display(), "Adding tool");
        assert_eq!(todos[0].display(), "Read config");
        assert!(summarize(&todos).contains("[>] Add tool"));
    }

    #[test]
    fn rejects_an_invalid_status() {
        let input = json!({ "todos": [ { "content": "x", "status": "nope" } ] });
        assert!(parse_todos(&input).is_err());
    }

    #[test]
    fn rejects_a_missing_content() {
        let input = json!({ "todos": [ { "content": "  ", "status": "pending" } ] });
        assert!(parse_todos(&input).is_err());
    }
}
