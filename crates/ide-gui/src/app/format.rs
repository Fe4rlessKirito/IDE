//! Small display formatters: tokens, cost, durations, model/provider labels, versions, paths, GitHub URLs and context budgets.

use super::integrations::integration_name;
use super::*;

pub(super) fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// `4.2s` or `1m 05s`.
pub(super) fn fmt_duration(ms: u64) -> String {
    let secs = ms as f64 / 1000.0;
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let minutes = (secs / 60.0).floor() as u64;
        let rest = (secs % 60.0).round() as u64;
        format!("{minutes}m {rest:02}s")
    }
}

/// Split a version or tag (`v1.2.3`) into numeric components.
pub(super) fn parse_version(text: &str) -> Vec<u64> {
    text.trim()
        .trim_start_matches(['v', 'V'])
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Whether release `candidate` is newer than the running `current` version.
pub(super) fn is_newer_version(candidate: &str, current: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

/// The directory prefix of a relative path (or the file itself at the root),
/// used for "Always allow here". Slash-normalised so matching is portable.
pub(super) fn path_prefix(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    match normalized.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => normalized,
    }
}

/// Turn a session title into a filesystem-safe file stem.
pub(super) fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Short display name for a model id (`anthropic/claude-sonnet-4.5` → `claude-sonnet-4.5`).
pub(super) fn short_model(model: &str) -> String {
    if model.is_empty() {
        return "model".to_string();
    }
    model.rsplit('/').next().unwrap_or(model).to_string()
}

/// Vendor grouping label for a model: `anthropic/claude…` → "Anthropic";
/// direct provider models use the provider's display name.
pub(super) fn model_vendor(provider: &str, model: &str) -> String {
    if let Some((prefix, _)) = model.split_once('/') {
        if !prefix.is_empty() && prefix != "accounts" {
            return vendor_label(prefix);
        }
    }
    integration_name(provider)
}

pub(super) fn vendor_label(prefix: &str) -> String {
    match prefix.to_ascii_lowercase().as_str() {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "x-ai" | "xai" => "xAI".into(),
        "google" => "Google".into(),
        "meta-llama" | "meta" => "Meta".into(),
        "mistralai" | "mistral" => "Mistral".into(),
        "deepseek" => "DeepSeek".into(),
        "qwen" => "Qwen".into(),
        "cohere" => "Cohere".into(),
        "nvidia" => "NVIDIA".into(),
        "perplexity" => "Perplexity".into(),
        "amazon" => "Amazon".into(),
        "microsoft" => "Microsoft".into(),
        "nousresearch" => "Nous Research".into(),
        _ => {
            let mut chars = prefix.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Other".into(),
            }
        }
    }
}

/// Human-friendly provider name (`tokenharbor` → `Token Harbor`).
pub(super) fn pretty_provider(id: &str) -> String {
    match id {
        "tokenharbor" | "token_harbor" => "Token Harbor".into(),
        "opencode" | "open_code" => "OpenCode".into(),
        "openai" => "OpenAI".into(),
        "anthropic" => "Anthropic".into(),
        "openrouter" => "OpenRouter".into(),
        "nvidia" => "Nvidia".into(),
        "ollama" => "Ollama".into(),
        "groq" => "Groq".into(),
        "deepseek" => "DeepSeek".into(),
        "lmstudio" | "lm_studio" => "LM Studio".into(),
        "orcarouter" | "orca_router" => "OrcaRouter".into(),
        other => other
            .split(['-', '_'])
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub(super) fn is_free(provider: &str, model: &str) -> bool {
    model.to_lowercase().contains("free") || provider == "opencode"
}

pub(super) fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The pixel width of `text` at `size` in the current UI font.
pub(super) fn measure_text(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(size),
            theme::MUTED,
        )
        .size()
        .x
}

/// Truncate `text` with an ellipsis so it fits within `max_width` at `size`.
/// Keeps the composer's model label from spilling out of its tray.
pub(super) fn fit_text(ui: &egui::Ui, text: &str, max_width: f32, size: f32) -> String {
    if measure_text(ui, text, size) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if measure_text(ui, &candidate, size) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// A cubic ease-out for the side-panel slide.
pub(super) fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Compact token count for the agent header ("1.2k", "842").
pub(super) fn fmt_tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// Compact USD estimate for the agent header ("$0.05", "<$0.01").
pub(super) fn fmt_cost(usd: f64) -> String {
    if usd <= 0.0 {
        "$0.00".into()
    } else if usd < 0.01 {
        "<$0.01".into()
    } else if usd < 100.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.0}")
    }
}

/// Normalize a git remote to its GitHub web URL, if it points at GitHub.
pub(super) fn github_base(remote: &str) -> Option<String> {
    let trimmed = remote.trim();
    let path = trimmed
        .strip_prefix("git@github.com:")
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))
        .or_else(|| trimmed.strip_prefix("https://github.com/"))
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git://github.com/"))?;
    let path = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .trim_end_matches('/');
    if path.is_empty() {
        None
    } else {
        Some(format!("https://github.com/{path}"))
    }
}

/// Add a scheme to a bare host so `localhost:5173` works from the URL bar.
pub(super) fn normalize_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw.contains("://") {
        raw.to_string()
    } else if raw.starts_with("localhost")
        || raw.starts_with("127.")
        || raw.starts_with("0.0.0.0")
        || raw.starts_with('[')
    {
        format!("http://{raw}")
    } else {
        format!("https://{raw}")
    }
}

/// Compact path for the terminal header (keep the last two components).
pub(super) fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() <= 2 {
        return path.to_string();
    }
    format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
}

pub(super) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Compact token count for the UI: `200k`, `1M`.
pub(super) fn format_tokens(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// The labelled rows of the context-budget panel (deterministic order).
pub(super) fn context_breakdown(estimate: &ide_agent::RequestEstimate) -> [(&'static str, u64); 3] {
    [
        ("System prompt", estimate.system),
        ("Conversation", estimate.conversation),
        ("Tool schemas", estimate.tools),
    ]
}

/// `used` as a whole-number percent of `budget` (0 when the budget is unset),
/// clamped to 0..=100 so the bar never overflows.
pub(super) fn budget_percent(used: u64, budget: u64) -> u32 {
    used.saturating_mul(100)
        .checked_div(budget)
        .map(|pct| pct.min(100) as u32)
        .unwrap_or(0)
}

pub(super) fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
