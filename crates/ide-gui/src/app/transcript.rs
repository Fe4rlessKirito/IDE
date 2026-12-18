//! Transcript rendering: user/assistant turns, Thought/Used collapsibles, tool rows, footers, plan rendering, empty state and live output.

use super::integrations::parse_openrouter_models;
use super::*;

/// Rebuild the latest plan recorded in a conversation (used when resuming a
/// persisted session, whose `todo_write` calls are in the message history).
pub(super) fn plan_from_history(messages: &[Message]) -> Vec<TodoItem> {
    let mut plan = Vec::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolUse { name, input, .. } = block {
                if name == "todo_write" {
                    if let Ok(todos) = ide_agent::parse_todos(input) {
                        plan = todos;
                    }
                }
            }
        }
    }
    plan
}

/// The agent's task plan, shown as a checklist above the transcript.
pub(super) fn render_plan(ui: &mut egui::Ui, plan: &[TodoItem]) {
    let done = plan
        .iter()
        .filter(|item| item.status == TaskStatus::Completed)
        .count();
    theme::card(theme::PANEL_ALT).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::List, 13.0, theme::MUTED);
            ui.label(
                egui::RichText::new("Plan")
                    .strong()
                    .size(12.0)
                    .color(theme::TEXT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{done}/{}", plan.len()))
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
        });
        ui.add_space(2.0);
        for item in plan {
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
                let center = rect.center();
                match item.status {
                    TaskStatus::Completed => {
                        icons::paint(ui.painter(), center, 13.0, theme::MUTED, icons::Icon::Check)
                    }
                    TaskStatus::InProgress => {
                        ui.painter().circle_filled(center, 4.0, theme::ACCENT);
                    }
                    TaskStatus::Pending => {
                        ui.painter().circle_stroke(
                            center,
                            4.0,
                            egui::Stroke::new(1.2_f32, theme::BORDER),
                        );
                    }
                }
                let color = match item.status {
                    TaskStatus::Completed => theme::MUTED,
                    TaskStatus::InProgress => theme::TEXT,
                    TaskStatus::Pending => theme::MUTED,
                };
                let mut text = egui::RichText::new(item.display()).size(12.5).color(color);
                if item.status == TaskStatus::Completed {
                    text = text.strikethrough();
                }
                ui.label(text);
            });
        }
    });
    ui.add_space(5.0);
}

/// A collapsible row whose disclosure caret sits at the **end** of the label
/// (egui's built-in `CollapsingHeader` puts it on the left). The open/closed
/// state persists by `id_salt`.
pub(super) fn collapsible_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    text: &str,
    size: f32,
    add_body: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.make_persistent_id(id_salt);
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), egui::Sense::click());
    if response.clicked() {
        state.toggle(ui);
    }
    let openness = state.openness(ui.ctx());
    let color = if response.hovered() {
        theme::TEXT
    } else {
        theme::MUTED
    };
    let text_left = rect.left_center() + egui::vec2(2.0, 0.0);
    let font = egui::FontId::proportional(size);
    let text_width = ui
        .fonts(|fonts| fonts.layout_no_wrap(text.to_owned(), font.clone(), color))
        .size()
        .x;
    ui.painter()
        .text(text_left, egui::Align2::LEFT_CENTER, text, font, color);
    // The disclosure caret, right after the label text (not the row edge).
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(text_left.x + text_width + 9.0, rect.center().y),
        egui::vec2(12.0, 12.0),
    );
    let icon_response = response.clone().with_new_rect(icon_rect);
    egui::collapsing_header::paint_default_icon(ui, openness, &icon_response);
    if state.is_open() {
        state.show_body_indented(&response, ui, |ui| add_body(ui));
    }
    state.store(ui.ctx());
}

/// One diff line: a full-width background highlight for adds/removes, with the/// text left in the normal foreground colour (the line is coloured, not the
/// glyphs). Wraps like the rest of the panel.
pub(super) fn diff_line(
    ui: &mut egui::Ui,
    prefix: char,
    text: &str,
    bg: Option<egui::Color32>,
    color: egui::Color32,
) {
    let available = ui.available_width().max(40.0);
    let job = egui::text::LayoutJob::simple(
        format!("{prefix} {text}"),
        egui::FontId::monospace(11.5),
        color,
        available - 6.0,
    );
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let height = galley.size().y.max(17.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(available, height), egui::Sense::hover());
    if let Some(fill) = bg {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(2), fill);
    }
    ui.painter()
        .galley(rect.left_top() + egui::vec2(3.0, 0.0), galley, color);
}

/// What a click on a tool row's file asks the chat surface to do.
#[derive(Clone)]
pub(super) enum ChatOpen {
    /// Open a code file in the editor, or a readable text file as a preview.
    File(String),
    /// Open the edited file in the editor and show this call's changed lines.
    Edit {
        path: String,
        before: Option<String>,
        after: String,
    },
}

/// Render the full conversation. User turns are right-aligned with a soft
/// highlight; assistant turns are plain and left-aligned, with a collapsible
/// `Thought` block, the step's grouped tool calls, and a metadata footer.
pub(super) fn render_chat(
    ui: &mut egui::Ui,
    messages: &[Message],
    images: &mut HashMap<u64, ImageAttachment>,
    open: &mut Option<ChatOpen>,
) -> Option<ImageAttachment> {
    let mut results: HashMap<String, (String, bool)> = HashMap::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolResult {
                id,
                content,
                is_error,
            } = block
            {
                results.insert(id.0.clone(), (content.clone(), *is_error));
            }
        }
    }

    // Only the **last** assistant message of each turn shows the model/tok/s
    // footer; the intermediate steps of the tool loop stay clean.
    let mut turn_end = vec![false; messages.len()];
    {
        let mut seen = false;
        for i in (0..messages.len()).rev() {
            match messages[i].role {
                Role::User => seen = false,
                Role::Assistant if !seen => {
                    turn_end[i] = true;
                    seen = true;
                }
                _ => {}
            }
        }
    }

    let mut opened = None;
    for (index, message) in messages.iter().enumerate() {
        match message.role {
            Role::User => {
                if let Some(image) = render_user_message(ui, message, images) {
                    opened = Some(image);
                }
            }
            Role::Assistant => {
                render_assistant_message(ui, index, message, &results, turn_end[index], open);
            }
            Role::Tool | Role::System => {}
        }
    }
    opened
}

/// A user turn: right-aligned, with a soft panel highlight and no role label.
pub(super) fn render_user_message(
    ui: &mut egui::Ui,
    message: &Message,
    images: &mut HashMap<u64, ImageAttachment>,
) -> Option<ImageAttachment> {
    let text = message.text_content();
    let mut opened = None;
    let full = ui.available_width();
    let max_w = (full * 0.82).max(160.0);
    // Measure the natural width so the bubble only takes as much as it needs.
    let natural = if text.trim().is_empty() {
        0.0
    } else {
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &text,
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(13.5),
                color: theme::TEXT,
                ..Default::default()
            },
        );
        job.wrap.max_width = f32::INFINITY;
        ui.fonts(|fonts| fonts.layout_job(job)).size().x
    };
    let width = if message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }))
    {
        max_w
    } else {
        natural.min(max_w).max(120.0)
    };
    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
        egui::Frame::NONE
            .fill(theme::PANEL_ALT)
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                // A definite-width, left-to-right child forces the text to wrap
                // (the inherited right-to-left layout would not wrap a label).
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(width);
                        if !text.trim().is_empty() {
                            ui.label(egui::RichText::new(&text).size(13.5).color(theme::TEXT));
                        }
                        let mut first = text.trim().is_empty();
                        for block in &message.content {
                            if let ContentBlock::Image { media_type, data } = block {
                                if !first {
                                    ui.add_space(6.0);
                                }
                                first = false;
                                let key = image_key(media_type, data);
                                if !images.contains_key(&key) {
                                    // Keep the cache bounded across long chats/session switches.
                                    if images.len() > 24 {
                                        images.clear();
                                    }
                                    images.insert(
                                        key,
                                        ImageAttachment::from_base64(media_type, data),
                                    );
                                }
                                let Some(entry) = images.get_mut(&key) else {
                                    continue;
                                };
                                if entry.width == 0 || entry.height == 0 {
                                    continue;
                                }
                                let (width, height) = (entry.width as f32, entry.height as f32);
                                let scale = (300.0 / width).min(180.0 / height);
                                let size = egui::vec2(width * scale, height * scale);
                                if let Some(texture) = entry.texture(ui.ctx()).cloned() {
                                    let response = ui.add(
                                        egui::Image::new(&texture)
                                            .fit_to_exact_size(size)
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .sense(egui::Sense::click()),
                                    );
                                    if response.clicked() {
                                        opened = Some(entry.clone());
                                    }
                                    response.on_hover_text("Click to expand");
                                }
                            }
                        }
                    },
                );
            });
    });
    ui.add_space(12.0);
    opened
}

/// An assistant turn: a collapsible `Thought` block, the response text, the
/// step's tool calls behind one header, and a `model · time · tok/s` footer.
pub(super) fn render_assistant_message(
    ui: &mut egui::Ui,
    index: usize,
    message: &Message,
    results: &HashMap<String, (String, bool)>,
    show_footer: bool,
    open: &mut Option<ChatOpen>,
) {
    let text = message.text_content();
    let meta = message.meta.as_ref();

    // Model reasoning, collapsed by default.
    if let Some(reasoning) = meta.and_then(|meta| meta.reasoning.as_deref()) {
        if !reasoning.trim().is_empty() {
            let secs = meta.map(|meta| meta.elapsed_ms / 1000).unwrap_or(0);
            collapsible_row(
                ui,
                ("thought", index),
                &format!("Thought  {secs}s"),
                11.5,
                |ui| {
                    ui.label(
                        egui::RichText::new(reasoning)
                            .italics()
                            .size(11.5)
                            .color(theme::MUTED),
                    );
                },
            );
            ui.add_space(4.0);
        }
    }

    if !text.trim().is_empty() {
        markdown::render(ui, &text);
        ui.add_space(4.0);
    }

    let tools: Vec<(&str, &str, &serde_json::Value)> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, input } if name != "todo_write" => {
                Some((id.0.as_str(), name.as_str(), input))
            }
            _ => None,
        })
        .collect();
    if !tools.is_empty() {
        render_tool_group(ui, index, &tools, results, open);
    }

    if show_footer {
        if let Some(footer) = meta.and_then(message_footer) {
            ui.add_space(2.0);
            ui.label(egui::RichText::new(footer).color(theme::MUTED).size(10.5));
        }
    }
    ui.add_space(12.0);
}

/// All tool calls from one assistant step, behind a single `Used N …` header.
pub(super) fn render_tool_group(
    ui: &mut egui::Ui,
    index: usize,
    tools: &[(&str, &str, &serde_json::Value)],
    results: &HashMap<String, (String, bool)>,
    open: &mut Option<ChatOpen>,
) {
    let mut kinds: Vec<String> = Vec::new();
    for (_, name, _) in tools {
        let kind = tool_group_kind(name);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let header = format!("Used {}  {}", tools.len(), kinds.join(", "));
    collapsible_row(ui, ("tool-group", index), &header, 12.0, |ui| {
        for (id, name, input) in tools {
            tool_row(ui, id, name, input, results, open);
        }
    });
    ui.add_space(4.0);
}

/// One summary row inside a tool group: icon, verb, target and (for file edits)
/// the added/removed line counts. The result is shown on hover.
pub(super) fn tool_row(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    input: &serde_json::Value,
    results: &HashMap<String, (String, bool)>,
    open: &mut Option<ChatOpen>,
) {
    let (verb, target) = describe_tool(name, input);
    let icon = icons::Icon::for_file(&target);
    let stats = tool_file_stats(name, input, results.get(id));
    // A successful file edit can show its own diff; anything else just opens.
    let edit = stats.as_ref().and_then(|_| tool_edit_change(name, input));
    // File-touching tools let the target be clicked to open it in the editor.
    let is_file = matches!(
        name,
        "read_file" | "write_file" | "replace_in_file" | "read_symbol"
    ) && !target.is_empty()
        && target != ".";
    let response = ui
        .horizontal(|ui| {
            icons::icon(ui, icon, 13.0, theme::MUTED);
            ui.label(
                egui::RichText::new(&verb)
                    .strong()
                    .size(11.5)
                    .color(theme::TEXT),
            );
            if !target.is_empty() {
                let text = truncate_chars(&target, 60);
                if is_file {
                    // A hand-painted click target so it stays muted until hover
                    // (a `Label` with a click sense would paint at full contrast).
                    let font = egui::FontId::proportional(11.0);
                    let size = ui
                        .fonts(|fonts| {
                            fonts.layout_no_wrap(text.clone(), font.clone(), theme::MUTED)
                        })
                        .size();
                    let (rect, label) = ui.allocate_exact_size(size, egui::Sense::click());
                    let color = if label.hovered() {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    };
                    let galley = ui.fonts(|fonts| fonts.layout_no_wrap(text, font, color));
                    ui.painter().galley(rect.left_top(), galley, color);
                    if label.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let hint = if edit.is_some() {
                        "Open in editor and show the changed lines"
                    } else if is_code_path(Path::new(&target)) {
                        "Open in editor"
                    } else {
                        "Open read-only preview"
                    };
                    if label.on_hover_text(hint).clicked() {
                        *open = Some(match &edit {
                            Some((before, after)) => ChatOpen::Edit {
                                path: target.clone(),
                                before: before.clone(),
                                after: after.clone(),
                            },
                            None => ChatOpen::File(target.clone()),
                        });
                    }
                } else {
                    ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.0));
                }
            }
            if let Some((added, removed)) = stats {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("-{removed}"))
                            .color(theme::DANGER)
                            .size(11.0),
                    );
                    ui.label(
                        egui::RichText::new(format!("+{added}"))
                            .color(theme::SYN_STRING)
                            .size(11.0),
                    );
                });
            }
        })
        .response;
    if let Some((content, is_error)) = results.get(id) {
        let prefix = if *is_error { "error: " } else { "" };
        response.on_hover_text(truncate(&format!("{prefix}{content}"), 1500));
    }
}

/// The `(before, after)` text an edit tool applied. `write_file` only carries
/// the new content; its before-state comes from the change ledger at click time.
pub(super) fn tool_edit_change(
    name: &str,
    input: &serde_json::Value,
) -> Option<(Option<String>, String)> {
    match name {
        "write_file" => Some((
            None,
            input
                .get("content")
                .and_then(|value| value.as_str())?
                .to_string(),
        )),
        "replace_in_file" => Some((
            Some(
                input
                    .get("old")
                    .and_then(|value| value.as_str())?
                    .to_string(),
            ),
            input
                .get("new")
                .and_then(|value| value.as_str())?
                .to_string(),
        )),
        _ => None,
    }
}

/// `(added, removed)` line counts for file-editing tools.
///
/// Counts come from the tool's own input, but two refinements keep them honest:
/// a row only claims a line change when the edit **succeeded** (a failed or
/// denied write shows nothing), and `replace_in_file` multiplies by the
/// occurrence count the tool reported, so `all: true` over several matches adds
/// up instead of counting one block.
pub(super) fn tool_file_stats(
    name: &str,
    input: &serde_json::Value,
    result: Option<&(String, bool)>,
) -> Option<(usize, usize)> {
    let (content, is_error) = result?;
    if *is_error {
        return None;
    }
    let lines = |text: &str| text.lines().count();
    match name {
        "write_file" => {
            let body = input.get("content").and_then(|v| v.as_str())?;
            Some((lines(body), 0))
        }
        "replace_in_file" => {
            let old = input.get("old").and_then(|v| v.as_str())?;
            let new = input.get("new").and_then(|v| v.as_str())?;
            let count = replaced_occurrences(content).unwrap_or(1).max(1);
            Some((lines(new) * count, lines(old) * count))
        }
        _ => None,
    }
}

/// The occurrence count a `replace_in_file` result reported:
/// `replaced 3 occurrence(s) in …` → `3`.
pub(super) fn replaced_occurrences(result: &str) -> Option<usize> {
    result
        .strip_prefix("replaced ")?
        .split_once(' ')?
        .0
        .parse()
        .ok()
}

/// A short, human label for the tool kind used in the `Used N …` header.
pub(super) fn tool_group_kind(name: &str) -> String {
    match name {
        "read_file" | "read_symbol" => "Read".into(),
        "write_file" | "replace_in_file" => "Edit".into(),
        "list_dir" | "find_files" => "List".into(),
        "search_symbols" => "Search".into(),
        "read_skill" => "Skill".into(),
        "remember" | "forget" | "read_note" | "search_memory" => "Memory".into(),
        "task" => "Task".into(),
        "todo_write" => "Plan".into(),
        other => other
            .split_once("__")
            .map(|(_, tool)| tool.to_string())
            .unwrap_or_else(|| other.to_string()),
    }
}

/// The `model · time · tok/s` line shown under an assistant turn.
pub(super) fn message_footer(meta: &MessageMeta) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(model) = &meta.model {
        if !model.trim().is_empty() {
            parts.push(short_model(model));
        }
    }
    if meta.elapsed_ms > 0 {
        parts.push(fmt_duration(meta.elapsed_ms));
    }
    if let Some(tps) = meta.tokens_per_second() {
        parts.push(format!("{tps:.0} tok/s"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// The live "generating" block: reasoning, tool activity, streaming text and a
/// live tokens-per-second estimate under it. No card; it floats like the rest.
pub(super) fn render_live(
    ui: &mut egui::Ui,
    reasoning: &str,
    streaming: &str,
    activity: &[Activity],
    elapsed: u64,
    model: &str,
    retrying: Option<&str>,
) {
    if !reasoning.trim().is_empty() {
        collapsible_row(
            ui,
            "live-thought",
            &format!("Thought  {elapsed}s"),
            11.5,
            |ui| {
                ui.label(
                    egui::RichText::new(truncate(reasoning, 4000))
                        .italics()
                        .size(11.5)
                        .color(theme::MUTED),
                );
            },
        );
        ui.add_space(4.0);
    }

    for row in activity {
        let (status, color) = match row.done {
            Some(true) => (icons::Icon::Check, theme::SYN_STRING),
            Some(false) => (icons::Icon::Close, theme::DANGER),
            None => (icons::Icon::Dot, theme::WARN),
        };
        ui.horizontal(|ui| {
            icons::icon(ui, status, 13.0, color);
            ui.label(
                egui::RichText::new(format!("{}  {}", row.verb, row.target))
                    .size(11.5)
                    .color(theme::TEXT),
            );
        });
    }

    ui.add_space(2.0);
    if let Some(reason) = retrying {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Dot, 12.0, theme::WARN);
            ui.label(
                egui::RichText::new(format!("Retrying · {}", truncate(reason, 120)))
                    .color(theme::WARN)
                    .size(12.0),
            );
        });
    } else if streaming.trim().is_empty() {
        ui.label(
            egui::RichText::new("thinking…")
                .color(theme::MUTED)
                .italics()
                .size(13.0),
        );
    } else {
        markdown::render(ui, streaming);
        // A live estimate: ~4 chars per token over the elapsed time.
        let tps = if elapsed > 0 {
            (streaming.chars().count() as f64 / 4.0) / elapsed as f64
        } else {
            0.0
        };
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(format!("{tps:.0} tok/s"))
                .color(theme::MUTED)
                .size(10.5),
        );
    }

    ui.add_space(4.0);
    let mut footer = String::new();
    if !model.trim().is_empty() {
        footer.push_str(&short_model(model));
    }
    if !footer.is_empty() {
        footer.push_str(" · ");
    }
    footer.push_str(&format!("{elapsed}s · esc to interrupt"));
    ui.label(egui::RichText::new(footer).color(theme::MUTED).size(10.5));
    ui.add_space(12.0);
}

/// Fetch the latest release tag from the GitHub API for `owner/name`.
pub(super) async fn fetch_latest_tag(repo: &str) -> Result<String, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let response = reqwest::Client::new()
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            concat!("rush-ide/", env!("CARGO_PKG_VERSION")),
        )
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", response.status()));
    }
    let value: serde_json::Value = response.json().await.map_err(|err| err.to_string())?;
    value
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "release has no tag_name".to_string())
}

/// OpenRouter's public catalogue has context windows, modalities and supported
/// parameters for hundreds of models. It needs no key and is used as a general
/// metadata source; entries are also keyed by normalized model name so direct
/// providers (Anthropic, OpenAI, …) can match.
pub(super) async fn fetch_openrouter_metadata() -> Result<Vec<(String, ModelMeta)>, String> {
    let response = reqwest::Client::new()
        .get("https://openrouter.ai/api/v1/models")
        .header(
            reqwest::header::USER_AGENT,
            concat!("rush-ide/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("OpenRouter returned HTTP {}", response.status()));
    }
    let value: serde_json::Value = response.json().await.map_err(|err| err.to_string())?;
    Ok(parse_openrouter_models(&value))
}

/// Empty chat state with prompt starters (the "hardest screen in AI products").
pub(super) fn render_empty_state(ui: &mut egui::Ui, provider_ready: bool) -> Option<EmptyChoice> {
    if !provider_ready {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("Connect a model provider")
                    .strong()
                    .size(15.0),
            );
            ui.label(
                egui::RichText::new("Add an API key to start using the agent.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        });
        ui.add_space(10.0);
        if ui
            .add_sized(
                [ui.available_width(), 30.0],
                egui::Button::new(egui::RichText::new("Connect a provider").size(12.5)),
            )
            .clicked()
        {
            return Some(EmptyChoice::Connect);
        }
        return None;
    }

    let mut chosen = None;

    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new("What should the agent do?")
                .strong()
                .size(15.0),
        );
        ui.label(
            egui::RichText::new("Delegate a task; it plans, edits, and reports back.")
                .color(theme::MUTED)
                .size(12.0),
        );
    });
    ui.add_space(10.0);

    let starters = [
        "Explain how this codebase is structured",
        "Fix the failing tests",
        "Review my uncommitted changes",
        "Add tests for the active file",
        "Find and remove dead code",
    ];
    for starter in starters {
        if ui
            .add_sized(
                [ui.available_width(), 26.0],
                egui::Button::new(egui::RichText::new(starter).size(12.5)),
            )
            .clicked()
        {
            chosen = Some(starter.to_string());
        }
    }

    chosen.map(EmptyChoice::Starter)
}

/// Classify a tool call for the approval dialog (tiered permission gates).
pub(super) fn approval_tier(tool: &str) -> (&'static str, egui::Color32) {
    let destructive = ["delete", "remove", "shell", "exec", "command"]
        .iter()
        .any(|needle| tool.contains(needle));
    if destructive {
        ("Destructive", theme::DANGER)
    } else {
        ("Write", theme::INFO)
    }
}

/// Turn a tool name + input into a human sentence fragment ("Read src/main.rs").
pub(super) fn describe_tool(name: &str, input: &serde_json::Value) -> (String, String) {
    let path = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
    match name {
        "read_file" => ("Read".into(), path.into()),
        "write_file" => ("Wrote".into(), path.into()),
        "list_dir" => (
            "Listed".into(),
            if path.is_empty() {
                ".".into()
            } else {
                path.into()
            },
        ),
        "replace_in_file" => ("Edited".into(), path.into()),
        "todo_write" => ("Planned".into(), String::new()),
        "task" => {
            let desc = input
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let target = if desc.is_empty() {
                input
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(|p| truncate_chars(p, 48))
                    .unwrap_or_default()
            } else {
                desc.to_string()
            };
            ("Delegated".into(), target)
        }
        _ => match name.split_once("__") {
            Some((server, tool)) => (server.to_string(), tool.to_string()),
            None => (name.to_string(), path.to_string()),
        },
    }
}

/// A session as Markdown: a title header and each message by role.
pub(super) fn session_markdown(session: &ide_core::Session) -> String {
    let mut out = format!("# {}\n\n", session.title.trim());
    for message in &session.messages {
        let role = match message.role {
            ide_core::message::Role::User => "User",
            ide_core::message::Role::Assistant => "Assistant",
            ide_core::message::Role::System => "System",
            ide_core::message::Role::Tool => "Tool",
        };
        out.push_str(&format!("## {role}\n\n"));
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => {
                    out.push_str(text);
                    out.push_str("\n\n");
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    out.push_str(&format!(
                        "**tool `{name}`**\n\n```json\n{}\n```\n\n",
                        serde_json::to_string_pretty(input).unwrap_or_default()
                    ));
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    let label = if *is_error {
                        "tool error"
                    } else {
                        "tool result"
                    };
                    out.push_str(&format!("*{label}*\n\n```\n{content}\n```\n\n"));
                }
                ContentBlock::Image { .. } => {
                    out.push_str("*image*\n\n");
                }
            }
        }
    }
    out
}
