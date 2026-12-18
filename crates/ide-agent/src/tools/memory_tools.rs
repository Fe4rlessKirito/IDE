//! Memory tools: remember/forget/read_note/search_memory.

use super::*;

pub struct RememberTool;

#[async_trait]
impl Tool for RememberTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "remember".into(),
            description: "Record a durable fact so a future session does not have to relearn it. \
                          Notes are Markdown files with a title, a one-sentence description and an \
                          optional body; `hubs` attaches the note to existing hub notes (find \
                          them in the memory index). Scope `project` writes to this repo \
                          (committed), `app` to the cross-project vault, `preference` adds a \
                          behavioural rule. Do not record what a grep could recover, and do not \
                          record task state."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app", "preference"],
                        "description": "Where to record it (default `project`)."
                    },
                    "title": { "type": "string", "description": "Short note title." },
                    "description": {
                        "type": "string",
                        "description": "One sentence; shown in the hub's table of contents."
                    },
                    "body": { "type": "string", "description": "The fact itself (Markdown)." },
                    "hubs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Existing hub notes this belongs to. Empty creates a top-level hub."
                    },
                    "replace": {
                        "type": "boolean",
                        "description": "Update an existing note with the same title instead of refusing."
                    },
                    "text": {
                        "type": "string",
                        "description": "The rule, when scope is `preference`."
                    }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        if scope == "preference" {
            let text = require_str(&input, "text")?;
            let path = preferences_file(ctx)?;
            ctx.record(&path);
            let prefs = memory::Preferences::new(&path);
            return match prefs.add(&text).map_err(fail)? {
                memory::PreferenceAdd::Added => Ok(format!("preference recorded: {text}")),
                memory::PreferenceAdd::Duplicate => {
                    Ok(format!("preference already recorded: {text}"))
                }
            };
        }

        let vault = memory_vault(ctx, scope)?;
        let title = require_str(&input, "title")?;
        let description = require_str(&input, "description")?;
        let body = input.get("body").and_then(Value::as_str).unwrap_or("");
        let replace = input
            .get("replace")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let hubs: Vec<String> = input
            .get("hubs")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        record_vault(ctx, vault.dir());
        let result = vault
            .remember(
                memory::RememberInput {
                    title: &title,
                    description: &description,
                    body,
                    hubs: &hubs,
                },
                replace,
            )
            .map_err(fail)?;

        let mut out = if result.wrote {
            if result.replaced {
                format!("updated `{}`", result.slug)
            } else {
                format!("recorded `{}`", result.slug)
            }
        } else {
            format!("`{}` already exists", result.slug)
        };
        if !hubs.is_empty() {
            out.push_str(&format!(" in {}", hubs.join(", ")));
        }
        for warning in result.warnings {
            out.push('\n');
            out.push_str(&warning);
        }
        Ok(out)
    }
}

pub struct ForgetTool;

#[async_trait]
impl Tool for ForgetTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "forget".into(),
            description: "Remove a memory note that is wrong or out of date. A hub with members \
                          is refused unless `cascade`, which moves its members up to the hub's \
                          own hubs instead of deleting them. Scope `preference` removes a rule."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app", "preference"],
                        "description": "Where the note lives (default `project`)."
                    },
                    "title": { "type": "string", "description": "Note title or slug." },
                    "text": {
                        "type": "string",
                        "description": "The rule to remove, when scope is `preference`."
                    },
                    "cascade": {
                        "type": "boolean",
                        "description": "Reparent a hub's members instead of refusing."
                    }
                }
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        if scope == "preference" {
            let text = require_str(&input, "text")?;
            let path = preferences_file(ctx)?;
            ctx.record(&path);
            let prefs = memory::Preferences::new(&path);
            return match prefs.remove(&text).map_err(fail)? {
                Some(removed) => Ok(format!("forgot preference: {removed}")),
                None => Ok(format!("no preference matching `{text}`")),
            };
        }

        let vault = memory_vault(ctx, scope)?;
        let name = input
            .get("title")
            .and_then(Value::as_str)
            .or_else(|| input.get("slug").and_then(Value::as_str))
            .ok_or_else(|| ToolError::InvalidInput("missing field `title`".into()))?;
        let cascade = input
            .get("cascade")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        record_vault(ctx, vault.dir());
        let result = vault.forget(name, cascade).map_err(fail)?;

        let mut out = format!("forgot `{}`", result.slug);
        if !result.reparented.is_empty() {
            out.push_str(&format!("; moved up: {}", result.reparented.join(", ")));
        }
        if !result.references.is_empty() {
            out.push_str(&format!(
                "\nstill referenced by: {} (links were left as-is)",
                result.references.join(", ")
            ));
        }
        Ok(out)
    }
}

pub struct ReadNoteTool;

#[async_trait]
impl Tool for ReadNoteTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "read_note".into(),
            description: "Read a memory note by slug or title, with its hubs, member notes and \
                          backlinks. `index` returns the full memory index. Use this instead of \
                          `read_file` for memory: it resolves names and shows how notes connect."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Note slug or title, or `index`." },
                    "scope": {
                        "type": "string",
                        "enum": ["project", "app"],
                        "description": "Which vault (default `project`)."
                    }
                },
                "required": ["name"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let name = require_str(&input, "name")?;
        let scope = input
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        let vault = memory_vault(ctx, scope)?;

        if name.trim().eq_ignore_ascii_case("index") {
            let path = vault.index_path();
            let text = std::fs::read_to_string(&path).map_err(|_| {
                ToolError::Failed(format!("no memory index yet at {}", path.display()))
            })?;
            return Ok(text);
        }

        let note = vault.get(&name).ok_or_else(|| {
            let hubs: Vec<String> = vault.hubs().into_iter().map(|hub| hub.slug).collect();
            ToolError::Failed(format!(
                "no memory note `{name}`. Hubs: {}",
                if hubs.is_empty() {
                    "none".to_string()
                } else {
                    hubs.join(", ")
                }
            ))
        })?;

        let mut out = format!(
            "# {} ({})\n{}\nhubs: {}\n\n{}",
            note.title,
            note.slug,
            note.description,
            if note.hubs.is_empty() {
                "none (top-level)".to_string()
            } else {
                note.hubs.join(", ")
            },
            note.authored_body().trim()
        );
        let members = vault.members(&note.slug);
        if !members.is_empty() {
            out.push_str("\n\nMembers:\n");
            for member in members {
                out.push_str(&format!("- [[{}]] — {}\n", member.slug, member.description));
            }
        }
        let backlinks = vault.backlinks(&note.slug);
        if !backlinks.is_empty() {
            out.push_str("\nLinks here:\n");
            for link in backlinks {
                out.push_str(&format!("- [[{}]] — {}\n", link.slug, link.description));
            }
        }
        Ok(out)
    }
}

pub struct SearchMemoryTool;

#[async_trait]
impl Tool for SearchMemoryTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "search_memory".into(),
            description: "Search memory notes by words in the title, description or body. Use it \
                          when you do not know which note holds a fact — the app vault holds notes \
                          from past projects."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for." },
                    "scope": {
                        "type": "string",
                        "enum": ["app", "project", "all"],
                        "description": "Which vault (default `all`)."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum hits (default 8, max 20)."
                    }
                },
                "required": ["query"]
            }),
        }
    }

    async fn run(&self, ctx: &ToolContext, input: Value) -> ToolOutput {
        let query = require_str(&input, "query")?;
        let scope = input.get("scope").and_then(Value::as_str).unwrap_or("all");
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| (limit as usize).clamp(1, 20))
            .unwrap_or(8);

        let mut hits = Vec::new();
        if scope == "project" || scope == "all" {
            let vault = memory::Vault::new(memory::project_vault_dir(&ctx.root));
            hits.extend(memory::search_vault(&vault, &query, limit));
        }
        if scope == "app" || scope == "all" {
            if let Some(dir) = &ctx.app_memory {
                let vault = memory::Vault::new(dir.join("vault"));
                let mut app = memory::search_vault(&vault, &query, limit);
                for hit in &mut app {
                    hit.scope = "app";
                }
                hits.extend(app);
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
        hits.truncate(limit);
        if hits.is_empty() {
            return Ok(format!("nothing in memory matches `{query}`"));
        }
        let mut out = String::new();
        for hit in hits {
            out.push_str(&format!(
                "{}/{} — {}\n  {}\n",
                hit.scope, hit.slug, hit.description, hit.snippet
            ));
        }
        Ok(out)
    }
}

/// Resolve `scope` to a vault. `project` is the committed `<root>/.rush/memory`;
/// `app` is the searchable `<config>/memory/vault`.
fn memory_vault(ctx: &ToolContext, scope: &str) -> Result<memory::Vault, ToolError> {
    match scope {
        "" | "project" => Ok(memory::Vault::new(memory::project_vault_dir(&ctx.root))),
        "app" => ctx
            .app_memory
            .as_ref()
            .map(|dir| memory::Vault::new(dir.join("vault")))
            .ok_or_else(|| ToolError::Failed("app memory is not configured in this run".into())),
        other => Err(ToolError::InvalidInput(format!(
            "unknown scope `{other}` (expected `project`, `app` or `preference`)"
        ))),
    }
}

fn preferences_file(ctx: &ToolContext) -> Result<PathBuf, ToolError> {
    ctx.app_memory
        .as_ref()
        .map(|dir| dir.join("preferences.md"))
        .ok_or_else(|| ToolError::Failed("app memory is not configured in this run".into()))
}

/// Stash every file in a vault (and its index) before a write, so Review can
/// show and revert memory changes like any other edit.
fn record_vault(ctx: &ToolContext, dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md") {
                ctx.record(&path);
            }
        }
    }
    ctx.record(&dir.join(memory::INDEX_FILE));
}

fn fail(err: memory::MemoryError) -> ToolError {
    ToolError::Failed(err.to_string())
}
