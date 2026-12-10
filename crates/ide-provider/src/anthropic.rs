use async_stream::stream;
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use ide_core::message::{ContentBlock, Message, Role};
use serde_json::{json, Value};

use crate::provider::{Credentials, Provider, ProviderError};
use crate::types::{ChatEvent, ChatRequest, ChatStream, TokenUsage, ToolSchema};

/// Client for the Anthropic Messages API (`/v1/messages`), including native
/// streaming tool use and prompt-cache usage accounting.
pub struct AnthropicProvider {
    id: String,
    base_url: String,
    http: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(id: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            http: crate::provider::http_client(),
        }
    }

    fn endpoint(&self, creds: &Credentials) -> String {
        let base = creds
            .base_url
            .as_deref()
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream_chat(
        &self,
        creds: &Credentials,
        request: ChatRequest,
    ) -> Result<ChatStream, ProviderError> {
        let body = anthropic_request_body(&request);
        let mut http = self
            .http
            .post(self.endpoint(creds))
            .header("anthropic-version", "2023-06-01")
            .json(&body);
        if let Some(key) = &creds.api_key {
            http = http.header("x-api-key", key);
        }

        let resp = http.send().await?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(ProviderError::api(status, text));
        }

        let events = resp.bytes_stream().eventsource();

        let out = stream! {
            let mut events = Box::pin(events);
            // block index -> (tool id, accumulated json)
            let mut blocks: std::collections::HashMap<u64, (Option<String>, String)> =
                std::collections::HashMap::new();
            let mut input_tokens = 0u64;
            let mut cache_read = 0u64;
            let mut cache_write = 0u64;
            let mut stop_reason: Option<String> = None;

            while let Some(item) = events.next().await {
                let event = match item {
                    Ok(e) => e,
                    Err(e) => {
                        yield Err(ProviderError::Stream(format!("{e}")));
                        return;
                    }
                };

                let value: Value = match serde_json::from_str(&event.data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                match event.event.as_str() {
                    "message_start" => {
                        if let Some(usage) = value.get("message").and_then(|m| m.get("usage")) {
                            input_tokens = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            cache_read = usage.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            cache_write = usage.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                        }
                    }
                    "content_block_start" => {
                        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let block = value.get("content_block");
                        let kind = block.and_then(|b| b.get("type")).and_then(Value::as_str).unwrap_or("");
                        if kind == "tool_use" {
                            let id = block
                                .and_then(|b| b.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let name = block
                                .and_then(|b| b.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            blocks.insert(index, (Some(id.clone()), String::new()));
                            yield Ok(ChatEvent::ToolCallStart { id, name });
                        }
                    }
                    "content_block_delta" => {
                        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let delta = value.get("delta").cloned().unwrap_or(Value::Null);
                        let kind = delta.get("type").and_then(Value::as_str).unwrap_or("");
                        match kind {
                            "text_delta" => {
                                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                    yield Ok(ChatEvent::TextDelta(text.to_string()));
                                }
                            }
                            "thinking_delta" => {
                                if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                                    yield Ok(ChatEvent::ReasoningDelta(text.to_string()));
                                }
                            }
                            "input_json_delta" => {
                                let partial = delta
                                    .get("partial_json")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let id = blocks
                                    .get(&index)
                                    .and_then(|(id, _)| id.clone())
                                    .unwrap_or_default();
                                if let Some(entry) = blocks.get_mut(&index) {
                                    entry.1.push_str(partial);
                                }
                                if !partial.is_empty() {
                                    yield Ok(ChatEvent::ToolCallArgsDelta {
                                        id,
                                        delta: partial.to_string(),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    "content_block_stop" => {
                        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                        if let Some((Some(id), raw)) = blocks.remove(&index) {
                            let input = serde_json::from_str(&raw).unwrap_or(Value::Object(Default::default()));
                            yield Ok(ChatEvent::ToolCallEnd { id, input });
                        }
                    }
                    "message_delta" => {
                        stop_reason = value
                            .get("delta")
                            .and_then(|d| d.get("stop_reason"))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        if let Some(out) = value
                            .get("usage")
                            .and_then(|u| u.get("output_tokens"))
                            .and_then(Value::as_u64)
                        {
                            yield Ok(ChatEvent::Usage(TokenUsage {
                                input_tokens,
                                output_tokens: out,
                                cache_read_tokens: cache_read,
                                cache_write_tokens: cache_write,
                            }));
                        }
                    }
                    "message_stop" => {
                        yield Ok(ChatEvent::Done { stop_reason: stop_reason.clone() });
                        return;
                    }
                    "error" => {
                        let message = value
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("anthropic stream error")
                            .to_string();
                        yield Err(ProviderError::api(200, message));
                        return;
                    }
                    _ => {}
                }
            }

            yield Ok(ChatEvent::Done { stop_reason });
        };

        Ok(Box::pin(out))
    }

    async fn probe(&self, creds: &Credentials, model: &str) -> Result<String, ProviderError> {
        let body = json!({
            "model": model,
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "ping" }]
        });

        let mut request = self
            .http
            .post(self.endpoint(creds))
            .header("anthropic-version", "2023-06-01")
            .json(&body);
        if let Some(key) = &creds.api_key {
            request = request.header("x-api-key", key);
        }

        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::api(status.as_u16(), text));
        }

        Ok(format!("ok — {model} reachable"))
    }

    async fn list_models(&self, creds: &Credentials) -> Result<Vec<String>, ProviderError> {
        let base = creds
            .base_url
            .as_deref()
            .unwrap_or(&self.base_url)
            .trim_end_matches('/');
        let url = if base.ends_with("/v1") {
            format!("{base}/models")
        } else {
            format!("{base}/v1/models")
        };

        let mut request = self.http.get(url).header("anthropic-version", "2023-06-01");
        if let Some(key) = &creds.api_key {
            request = request.header("x-api-key", key);
        }

        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::api(status.as_u16(), text));
        }

        let value: Value = response.json().await?;
        let mut models: Vec<String> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|model| model.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        Ok(models)
    }
}

pub fn anthropic_request_body(request: &ChatRequest) -> Value {
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_tokens.unwrap_or(4096),
        "messages": anthropic_messages(&request.messages),
        "stream": true,
    });
    if let Some(system) = &request.system {
        body["system"] = json!(system);
    }
    if let Some(temp) = request.temperature {
        body["temperature"] = json!(temp);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(anthropic_tool).collect::<Vec<_>>());
    }
    body
}

fn anthropic_tool(tool: &ToolSchema) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.input_schema,
    })
}

/// Anthropic groups tool results into a `user` message; text and tool_use share
/// an `assistant` message.
fn anthropic_messages(messages: &[Message]) -> Vec<Value> {
    let mut out = Vec::new();
    for message in messages {
        match message.role {
            Role::System => { /* Hoisted into `system` by the caller. */ }
            Role::User => {
                let mut content = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text } if !text.is_empty() => {
                            content.push(json!({ "type": "text", "text": text }));
                        }
                        ContentBlock::Image { media_type, data } => {
                            content.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data,
                                }
                            }));
                        }
                        _ => {}
                    }
                }
                if content.is_empty() {
                    content.push(json!({ "type": "text", "text": message.text_content() }));
                }
                out.push(json!({ "role": "user", "content": content }));
            }
            Role::Assistant => {
                let mut content = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text } => {
                            content.push(json!({ "type": "text", "text": text }));
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            content.push(json!({
                                "type": "tool_use",
                                "id": id.0,
                                "name": name,
                                "input": input,
                            }));
                        }
                        ContentBlock::ToolResult { .. } => {}
                        ContentBlock::Image { .. } => {}
                    }
                }
                out.push(json!({ "role": "assistant", "content": content }));
            }
            Role::Tool => {
                let content: Vec<Value> = message
                    .tool_results()
                    .map(|(id, content, is_error)| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": id.0,
                            "content": content,
                            "is_error": is_error,
                        })
                    })
                    .collect();
                if !content.is_empty() {
                    out.push(json!({ "role": "user", "content": content }));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::message::Message;

    #[test]
    fn images_map_to_anthropic_image_blocks() {
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "look".into(),
                },
                ContentBlock::Image {
                    media_type: "image/jpeg".into(),
                    data: "BBBB".into(),
                },
            ],
            meta: None,
        };
        let mapped = anthropic_messages(&[message]);
        let parts = mapped[0]["content"].as_array().expect("content array");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image");
        assert_eq!(parts[1]["source"]["type"], "base64");
        assert_eq!(parts[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(parts[1]["source"]["data"], "BBBB");
    }
}
