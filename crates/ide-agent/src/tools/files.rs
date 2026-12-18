//! File tools: read_file, write_file, list_dir, replace_in_file.

use super::*;

pub struct ReadFileTool;

#[async_trait]
impl Tool for ReadFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_file".into(),
            description: "Read a UTF-8 text file from the workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root." },
                    "offset": { "type": "integer", "description": "1-based first line to return." },
                    "limit": { "type": "integer", "description": "Maximum number of lines." }
                },
                "required": ["path"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let text = std::fs::read_to_string(&path)?;
        let offset = input
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| l as usize)
            .unwrap_or(2000);

        let mut out = String::new();
        for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
            out.push_str(&format!("{:>5}\t{}\n", i + 1, line));
        }
        if out.is_empty() {
            out.push_str("(empty file or range beyond end)\n");
        }
        Ok(out)
    }
}

pub struct WriteFileTool;

#[async_trait]
impl Tool for WriteFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "write_file".into(),
            description: "Create or overwrite a workspace file with the given contents.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let content = require_str(&input, "content")?;
        ctx.record(&path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &content)?;
        ctx.refresh_symbols(&path);
        Ok(format!(
            "wrote {} bytes to {}",
            content.len(),
            path.display()
        ))
    }
}

pub struct ListDirTool;

#[async_trait]
impl Tool for ListDirTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "list_dir".into(),
            description: "List entries in a workspace directory.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Defaults to the workspace root." }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let relative = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let path = safe_path(&ctx.root, relative)?;
        let mut entries: Vec<(bool, String)> = Vec::new();
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            entries.push((is_dir, name));
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut out = String::new();
        for (is_dir, name) in entries {
            out.push_str(if is_dir { "d " } else { "f " });
            out.push_str(&name);
            out.push('\n');
        }
        Ok(out)
    }
}

pub struct ReplaceInFileTool;

#[async_trait]
impl Tool for ReplaceInFileTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "replace_in_file".into(),
            description:
                "Replace an exact substring in a workspace file. Fails if the substring occurs \
                 more than once unless `all` is true."
                    .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old": { "type": "string" },
                    "new": { "type": "string" },
                    "all": { "type": "boolean", "default": false }
                },
                "required": ["path", "old", "new"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let path = safe_path(&ctx.root, &require_str(&input, "path")?)?;
        let old = require_str(&input, "old")?;
        let new = require_str(&input, "new")?;
        let all = input.get("all").and_then(Value::as_bool).unwrap_or(false);
        if old.is_empty() {
            return Err(ToolError::InvalidInput("`old` must not be empty".into()));
        }
        let text = std::fs::read_to_string(&path)?;
        let count = text.matches(&old).count();
        if count == 0 {
            return Err(ToolError::Failed("substring not found".into()));
        }
        if count > 1 && !all {
            return Err(ToolError::Failed(format!(
                "substring occurs {count} times; pass `all: true` or be more specific"
            )));
        }
        ctx.record(&path);
        let updated = if all {
            text.replace(&old, &new)
        } else {
            text.replacen(&old, &new, 1)
        };
        std::fs::write(&path, &updated)?;
        ctx.refresh_symbols(&path);
        Ok(format!(
            "replaced {count} occurrence(s) in {}",
            path.display()
        ))
    }
}
