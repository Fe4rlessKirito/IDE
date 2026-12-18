//! Read-only search tools: search_symbols/read_symbol, archive search, read_skill.

use super::*;

pub struct SearchSymbolsTool;

#[async_trait]
impl Tool for SearchSymbolsTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_symbols".into(),
            description: "Search the project's symbol index across Rust, TypeScript/JavaScript, \
                          Python and Go (functions, methods, classes, structs, interfaces, \
                          traits, constants, types and modules) and return a short list of \
                          matches with their file and line. Cheaper than reading whole files: \
                          follow up with read_symbol to fetch one definition's current code."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Name or part of a name (case-insensitive); multiple terms must all match." },
                    "path": { "type": "string", "description": "Optional path substring filter, e.g. `src/editor`." },
                    "kind": { "type": "string", "description": "Optional kind filter: fn, class, struct, interface, enum, trait, const, static, var, type, mod." },
                    "limit": { "type": "integer", "description": "Maximum matches (default 20, max 50)." }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let path = input.get("path").and_then(Value::as_str);
        let kind = input.get("kind").and_then(Value::as_str);
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| (l as usize).clamp(1, 50))
            .unwrap_or(20);
        let Some(index) = &ctx.symbols else {
            return Err(ToolError::Failed(
                "the symbol index is not available in this run".into(),
            ));
        };
        let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
        let hits = index.search(&query, path, kind, limit);
        if hits.is_empty() {
            return Ok(format!(
                "no symbols match `{query}` (indexed: Rust, TypeScript/JavaScript, Python, Go; \
                 use list_dir/read_file for other languages)"
            ));
        }
        let mut out = String::new();
        for symbol in &hits {
            out.push_str(&format!(
                "{}\t{}\t{}\n",
                symbol.id(),
                symbol.kind,
                symbol.qualified
            ));
        }
        out.push_str("\nCall read_symbol with the first column (path:line) to read one.");
        Ok(out)
    }
}

pub struct ReadSymbolTool;

#[async_trait]
impl Tool for ReadSymbolTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_symbol".into(),
            description: "Read the current source of one symbol by its `path:line` id from \
                          search_symbols. Re-reads the file, so the code is never stale."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "`path/to/file.rs:line` from search_symbols." }
                },
                "required": ["id"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let id = require_str(&input, "id")?;
        let Some(index) = &ctx.symbols else {
            return Err(ToolError::Failed(
                "the symbol index is not available in this run".into(),
            ));
        };
        let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
        let (symbol, code) = index.read(id.trim()).map_err(ToolError::Failed)?;
        Ok(format!(
            "// {} ({} {}, lines {}-{})\n{}",
            symbol.id(),
            symbol.kind,
            symbol.qualified,
            symbol.line,
            symbol.end_line,
            code
        ))
    }
}

pub struct SearchArchiveTool;

#[async_trait]
impl Tool for SearchArchiveTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_archive".into(),
            description: "Search earlier conversation turns that were folded out of the prompt to \
                          save context. Returns matching group ids; use read_archive(id) for the \
                          original messages."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for (case-insensitive)." },
                    "limit": { "type": "integer", "description": "Maximum matches (default 8, max 20)." }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| (l as usize).clamp(1, 20))
            .unwrap_or(8);
        let Some(archive) = &ctx.archive else {
            return Err(ToolError::Failed(
                "no conversation archive in this run".into(),
            ));
        };
        let archive = archive.lock().unwrap_or_else(|e| e.into_inner());
        let hits = archive.search(&query, limit);
        if hits.is_empty() {
            return Ok(format!("nothing in the archive matches `{query}`"));
        }
        let mut out = String::new();
        for (id, snippet) in hits {
            out.push_str(&format!("#{id}\t{snippet}\n"));
        }
        Ok(out)
    }
}

pub struct ReadArchiveTool;

#[async_trait]
impl Tool for ReadArchiveTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_archive".into(),
            description: "Read the original messages of one folded conversation group by id."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Group id from the archive block or search_archive, e.g. `#3`." }
                },
                "required": ["id"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let raw = require_str(&input, "id")?;
        let id: usize = raw
            .trim()
            .trim_start_matches('#')
            .parse()
            .map_err(|_| ToolError::InvalidInput(format!("`{raw}` is not a group id")))?;
        let Some(archive) = &ctx.archive else {
            return Err(ToolError::Failed(
                "no conversation archive in this run".into(),
            ));
        };
        let archive = archive.lock().unwrap_or_else(|e| e.into_inner());
        let group = archive
            .read(id)
            .ok_or_else(|| ToolError::Failed(format!("no archived group #{id}")))?;
        let mut out = String::new();
        for message in &group.messages {
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => {
                        out.push_str(&format!("[{}] {text}\n\n", role_name(message.role)));
                    }
                    ContentBlock::ToolUse { name, input, .. } => {
                        out.push_str(&format!("[tool call] {name} {input}\n\n"));
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        let label = if *is_error {
                            "tool error"
                        } else {
                            "tool result"
                        };
                        out.push_str(&format!("[{label}] {content}\n\n"));
                    }
                    ContentBlock::Image { .. } => {
                        out.push_str("[image]\n\n");
                    }
                }
            }
        }
        const MAX_CHARS: usize = 24_000;
        if out.chars().count() > MAX_CHARS {
            out = out.chars().take(MAX_CHARS).collect::<String>();
            out.push_str("\n… [archived group truncated]");
        }
        Ok(out)
    }
}

pub struct ReadSkillTool;

#[async_trait]
impl Tool for ReadSkillTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_skill".into(),
            description: "Load the full instructions of a skill listed in the system prompt. \
                          Read the skill before following it."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name exactly as listed." }
                },
                "required": ["name"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = require_str(&input, "name")?;
        let skill = ctx
            .skills
            .iter()
            .find(|skill| skill.name == name.trim())
            .ok_or_else(|| {
                let available: Vec<&str> =
                    ctx.skills.iter().map(|skill| skill.name.as_str()).collect();
                ToolError::Failed(format!(
                    "unknown skill `{name}`. Available: {}",
                    if available.is_empty() {
                        "none".to_string()
                    } else {
                        available.join(", ")
                    }
                ))
            })?;
        Ok(format!(
            "# {}\n{}\n\n{}",
            skill.name, skill.description, skill.instructions
        ))
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}
