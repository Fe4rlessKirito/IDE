//! Model metadata, price/context estimates and model-name normalization.

use super::*;

/// Capabilities and limits for one model, either fetched from a provider
/// catalog (OpenRouter) or estimated from the model family.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// e.g. `text`, `image`, `audio`, `video`.
    #[serde(default)]
    pub input: Vec<String>,
    /// e.g. `text`, `image`, `audio`, `embeddings`.
    #[serde(default)]
    pub output: Vec<String>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub reasoning: bool,
    /// USD per **input** token, when the provider catalogue reports it
    /// (OpenRouter `/pricing/prompt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_price: Option<f64>,
    /// USD per **output** token (`/pricing/completion`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_price: Option<f64>,
}

impl ModelMeta {
    /// Merge another entry's known fields over this one (used to layer exact
    /// fetched data over family estimates).
    pub fn merge(&mut self, other: &ModelMeta) {
        if other.context_tokens.is_some() {
            self.context_tokens = other.context_tokens;
        }
        if other.max_output_tokens.is_some() {
            self.max_output_tokens = other.max_output_tokens;
        }
        if !other.input.is_empty() {
            self.input = other.input.clone();
        }
        if !other.output.is_empty() {
            self.output = other.output.clone();
        }
        if other.prompt_price.is_some() {
            self.prompt_price = other.prompt_price;
        }
        if other.completion_price.is_some() {
            self.completion_price = other.completion_price;
        }
        self.tools |= other.tools;
        self.reasoning |= other.reasoning;
    }
}

/// Rough USD-per-token `(input, output)` for well-known models, used only when no
/// catalogue price is available. Deliberately approximate — the tooltip labels
/// it an estimate. Values are per **1M** tokens, divided down here.
pub fn estimated_price(model: &str) -> Option<(f64, f64)> {
    let lower = model.to_ascii_lowercase();
    let per_m = |input: f64, output: f64| Some((input / 1_000_000.0, output / 1_000_000.0));
    if lower.contains("opus") {
        per_m(15.0, 75.0)
    } else if lower.contains("sonnet") {
        per_m(3.0, 15.0)
    } else if lower.contains("haiku") {
        per_m(0.8, 4.0)
    } else if lower.contains("gpt-4o-mini") {
        per_m(0.15, 0.6)
    } else if lower.contains("gpt-4o") || lower.contains("gpt-4.1") || lower.contains("gpt-4-turbo")
    {
        per_m(2.5, 10.0)
    } else if lower.contains("gpt-3.5") {
        per_m(0.5, 1.5)
    } else if lower.contains("gemini") && lower.contains("flash") {
        per_m(0.3, 2.5)
    } else if lower.contains("gemini") {
        per_m(1.25, 5.0)
    } else if lower.contains("grok") {
        per_m(3.0, 15.0)
    } else {
        None
    }
}

/// Normalize a model id for cross-provider matching: drop the vendor prefix,
/// lowercase, keep alphanumerics only (`claude-sonnet-4.5` → `claudesonnet45`).
pub fn normalize_model(model: &str) -> String {
    let short = model.rsplit('/').next().unwrap_or(model);
    short
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Context window estimate from the model family, used when no provider
/// catalog data exists. Deliberately conservative for unknowns.
pub fn estimated_context(model: &str) -> Option<u32> {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        Some(200_000)
    } else if lower.contains("gemini") {
        Some(1_000_000)
    } else if lower.contains("grok") {
        Some(131_072)
    } else if lower.contains("deepseek")
        || lower.contains("llama")
        || lower.contains("qwen")
        || lower.contains("mixtral")
        || lower.contains("mistral")
        || lower.contains("gemma")
        || lower.contains("gpt")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("o5")
    {
        Some(128_000)
    } else {
        None
    }
}
